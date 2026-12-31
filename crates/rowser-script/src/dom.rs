//! DOM bridge v0: the script-side DOM surface over the JS seam
//! (docs/decisions.md D58, leg 50).
//!
//! The `document` global (with `body`, `createElement`, `createTextNode`,
//! `getElementById`, the `cookie` accessor — since D84, its own module:
//! [`crate::cookie`] — and — since D63 — the `addEventListener`/
//! `removeEventListener`/`dispatchEvent` trio that makes it a
//! first-class event target), element and text nodes, the `window`
//! alias, and — since D78 — the element `classList` surface (its own
//! module: [`crate::class_list`]) and — since D102 — the element `style`
//! surface (its own module: [`crate::style`])
//! land atop the D56/D57 binding pattern: safe function-pointer shims (the
//! workspace denies `unsafe_code`), state riding the node object itself (a
//! hidden `__rowser_script_dom` property per node — the D57 per-target
//! listener-store design extends to every element, so elements work as
//! event targets with no rework), and fail-closed failures on the
//! [`ScriptError`](crate::ScriptError) taxonomy — nothing panics, and no
//! vendored-engine type crosses this crate's API.
//!
//! The surface is the script-side DOM: nodes are created and linked through
//! these bindings. Hydration from a parsed HTML document (D59) and the
//! windowed click→dispatch wiring (D60) ride atop this surface; the
//! propagation walk (D61) reads the `parent` links these bindings maintain.

use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    native_function::NativeFunctionPointer,
    object::{FunctionObjectBuilder, ObjectInitializer, builtins::JsArray, builtins::JsFunction},
    property::Attribute,
};

use crate::class_list::{CLASS_LIST_PROPERTY, build_class_list, class_list_get_shim};
use crate::engine::ScriptError;
use crate::events;
use crate::style::{STYLE_PROPERTY, build_style, style_get_shim};

/// The per-node hidden property carrying the DOM state
/// (`kind`/`tag`/`attrs`/`kids`/`parent`/`text` — `tag` is element-only,
/// `text` text-only). Page script could inspect or tamper with it — the
/// v0 realm has no isolation beyond the seam (the recorded D56 refinement
/// class); a malformed state fails closed.
const DOM_STATE_PROPERTY: &str = "__rowser_script_dom";

/// The state `kind` values (the discriminator every reader checks).
pub(crate) const KIND_ELEMENT: &str = "element";
pub(crate) const KIND_TEXT: &str = "text";
pub(crate) const KIND_DOCUMENT: &str = "document";

/// The step cap for every tree walk (the text-content collector, the
/// `getElementById` search, the selector query walks, and the ancestor
/// guard): a tampered or cyclic tree fails closed instead of hanging
/// (recorded refinement).
pub(crate) const MAX_WALK_STEPS: u64 = 1_000_000;

/// Installs the DOM-bridge globals into a fresh realm. Called from
/// [`JsEngine::new`](crate::JsEngine::new); fail-closed — a construction
/// failure is a [`ScriptError::Engine`].
pub(crate) fn install(context: &mut Context) -> Result<(), ScriptError> {
    let document = build_document(context).map_err(engine_error)?;
    let global = context.global_object();
    global
        .set(JsString::from("document"), document, true, context)
        .map(|_| ())
        .map_err(engine_error)?;
    // `window` aliases the realm's global object — the browser's
    // `window === globalThis` identity (recorded refinement: a distinct
    // Window wrapper object is a later slice).
    global
        .set(JsString::from("window"), global.clone(), true, context)
        .map(|_| ())
        .map_err(engine_error)?;
    Ok(())
}

/// Maps a vendored-engine failure onto the seam taxonomy.
pub(crate) fn engine_error(error: JsError) -> ScriptError {
    ScriptError::Engine(error.to_string())
}

/// A native `TypeError` for the fail-closed binding failures (the D56/D57
/// form).
pub(crate) fn type_error(message: impl Into<std::borrow::Cow<'static, str>>) -> JsError {
    JsError::from_native(JsNativeError::typ().with_message(message))
}

/// Builds one named native function value (the safe
/// `FunctionObjectBuilder` path — the D56/D57 discipline).
pub(crate) fn native_function(
    context: &mut Context,
    name: &str,
    shim: NativeFunctionPointer,
) -> JsFunction {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(shim))
        .name(name)
        .build()
}

/// The node's hidden DOM state. Fail-closed on a missing or non-object
/// state (tampering or corruption — the D56 class).
pub(crate) fn node_state(object: &JsObject, context: &mut Context) -> JsResult<JsObject> {
    let value = object.get(JsString::from(DOM_STATE_PROPERTY), context)?;
    value
        .as_object()
        .ok_or_else(|| type_error("the DOM node state is malformed"))
}

/// The state's `kind` discriminator. Fail-closed on anything but the three
/// known kinds.
pub(crate) fn state_kind(state: &JsObject, context: &mut Context) -> JsResult<&'static str> {
    let value = state.get(JsString::from("kind"), context)?;
    if let Some(text) = value.as_string() {
        match text.to_std_string_lossy().as_str() {
            KIND_ELEMENT => Ok(KIND_ELEMENT),
            KIND_TEXT => Ok(KIND_TEXT),
            KIND_DOCUMENT => Ok(KIND_DOCUMENT),
            _ => Err(type_error("the DOM node state is malformed")),
        }
    } else {
        Err(type_error("the DOM node state is malformed"))
    }
}

/// The state's `attrs` table. Fail-closed on a non-object table.
pub(crate) fn state_attrs(state: &JsObject, context: &mut Context) -> JsResult<JsObject> {
    let value = state.get(JsString::from("attrs"), context)?;
    value
        .as_object()
        .ok_or_else(|| type_error("the DOM node state is malformed"))
}

/// The state's `kids` children list. Fail-closed on a non-array list.
pub(crate) fn state_kids(state: &JsObject, context: &mut Context) -> JsResult<JsArray> {
    let value = state.get(JsString::from("kids"), context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the DOM children list is malformed"))?;
    JsArray::from_object(object).map_err(|_| type_error("the DOM children list is malformed"))
}

/// The state's `kids` children list, or `None` when the node carries no
/// kids list at all (the `document` object — its state has no `kids`
/// property, so a node whose parent is the document has no siblings).
/// A present-but-malformed list fails closed (the D56 class).
fn state_kids_opt(state: &JsObject, context: &mut Context) -> JsResult<Option<JsArray>> {
    let value = state.get(JsString::from("kids"), context)?;
    if value.is_undefined() {
        return Ok(None);
    }
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the DOM children list is malformed"))?;
    JsArray::from_object(object)
        .map(Some)
        .map_err(|_| type_error("the DOM children list is malformed"))
}

/// The state's `parent` link (`None` for a detached node). Fail-closed on
/// anything but an object, null, or undefined.
pub(crate) fn state_parent(state: &JsObject, context: &mut Context) -> JsResult<Option<JsObject>> {
    let value = state.get(JsString::from("parent"), context)?;
    if value.is_null() || value.is_undefined() {
        return Ok(None);
    }
    value
        .as_object()
        .map(Some)
        .ok_or_else(|| type_error("the DOM node state is malformed"))
}

/// Whether `object` carries DOM state at all (the hidden property absent).
/// A target without state is a plain object — the realm's global object or
/// a borrowed-method object; the propagation walk (D61) treats those as
/// detached. Present-but-malformed state is not "absent": the callers read
/// it through [`node_state`], which fails closed (the D56 class).
pub(crate) fn has_node_state(object: &JsObject, context: &mut Context) -> JsResult<bool> {
    let value = object.get(JsString::from(DOM_STATE_PROPERTY), context)?;
    Ok(!value.is_undefined())
}

/// The node's ancestor chain, innermost first: `[node, parent, ..., root]`.
/// The propagation walk (D61) reads it to build the event path. Fail-closed
/// on a self-loop cycle (the `appendChild` guard's message) and on a chain
/// deeper than the walk cap — a tampered cycle fails closed instead of
/// hanging (the [`MAX_WALK_STEPS`] discipline).
pub(crate) fn ancestor_chain(node: &JsObject, context: &mut Context) -> JsResult<Vec<JsObject>> {
    let mut chain = vec![node.clone()];
    let mut current = node.clone();
    for _ in 0..MAX_WALK_STEPS {
        let state = node_state(&current, context)?;
        match state_parent(&state, context)? {
            None => return Ok(chain),
            Some(parent) => {
                if parent == current {
                    return Err(type_error("the DOM parent chain is malformed"));
                }
                chain.push(parent.clone());
                current = parent;
            }
        }
    }
    Err(type_error("the DOM parent chain is too deep"))
}

/// The state's `tag` data (element nodes only): the uppercased tag name
/// the selector query (D62) matches type selectors against. Fail-closed on
/// a non-string.
pub(crate) fn state_tag(state: &JsObject, context: &mut Context) -> JsResult<String> {
    let value = state.get(JsString::from("tag"), context)?;
    if !value.is_string() {
        return Err(type_error("the DOM node state is malformed"));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// The state's `text` data (text nodes only). Fail-closed on a
/// non-string.
pub(crate) fn state_text(state: &JsObject, context: &mut Context) -> JsResult<String> {
    let value = state.get(JsString::from("text"), context)?;
    if !value.is_string() {
        return Err(type_error("the DOM node state is malformed"));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// Resolves `this` as an element node (fail-closed otherwise).
pub(crate) fn require_element(
    this: &JsValue,
    context: &mut Context,
    who: &str,
) -> JsResult<JsObject> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without an element")))?;
    let state = node_state(&object, context)?;
    if state_kind(&state, context)? != KIND_ELEMENT {
        return Err(type_error(format!("{who} requires an element")));
    }
    Ok(object)
}

/// Validates an appendable/removable child: it must carry DOM state and not
/// be the document (fail-closed otherwise).
fn require_node(object: &JsObject, context: &mut Context, who: &str) -> JsResult<()> {
    let state = node_state(object, context)?;
    if state_kind(&state, context)? == KIND_DOCUMENT {
        return Err(type_error(format!(
            "{who} expects an element or a text node"
        )));
    }
    Ok(())
}

/// Validates a string argument (fail-closed — the browser DOMString
/// coercion is a recorded refinement).
pub(crate) fn require_string(value: &JsValue, who: &str) -> JsResult<String> {
    if !value.is_string() {
        return Err(type_error(format!("{who} expects a string")));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// Resolves `this` as a tree node — an element or a text node — and
/// returns the node, its hidden state, and its `kind` discriminator.
/// Fail-closed on anything else (the D56/D57 class): the `document`
/// object and plain objects are not tree nodes here (the D58 list
/// records the `Window`/document-shape companions as later slices).
fn require_tree_node(
    this: &JsValue,
    who: &str,
    context: &mut Context,
) -> JsResult<(JsObject, JsObject, &'static str)> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without a node")))?;
    let state = node_state(&object, context)?;
    let kind = state_kind(&state, context)?;
    if kind == KIND_DOCUMENT {
        return Err(type_error(format!(
            "{who} requires an element or a text node"
        )));
    }
    Ok((object, state, kind))
}

/// Builds one element node: the hidden state, the data properties, the
/// method shims, the event trio (the D57 shims attached per element — the
/// per-target listener store needs no rework), and the reflected
/// accessors.
pub(crate) fn build_element(context: &mut Context, tag: String) -> JsResult<JsObject> {
    let tag_upper = tag.to_ascii_uppercase();
    let attrs = ObjectInitializer::new(context).build();
    let kids = JsArray::new(context)?;
    let state = ObjectInitializer::new(context)
        .property(
            JsString::from("kind"),
            JsString::from(KIND_ELEMENT),
            Attribute::all(),
        )
        .property(
            JsString::from("tag"),
            JsString::from(tag_upper.clone()),
            Attribute::all(),
        )
        .property(JsString::from("attrs"), attrs, Attribute::all())
        .property(JsString::from("kids"), kids, Attribute::all())
        .property(JsString::from("parent"), JsValue::null(), Attribute::all())
        .build();

    // The method functions are built before the initializer borrows the
    // context mutably (the events.rs precedent).
    let append_child = native_function(context, "appendChild", append_child_shim);
    let remove_child = native_function(context, "removeChild", remove_child_shim);
    let get_attribute = native_function(context, "getAttribute", get_attribute_shim);
    let set_attribute = native_function(context, "setAttribute", set_attribute_shim);
    let has_attribute = native_function(context, "hasAttribute", has_attribute_shim);
    let remove_attribute = native_function(context, "removeAttribute", remove_attribute_shim);
    let click = native_function(context, "click", click_shim);
    let add_event_listener =
        native_function(context, "addEventListener", events::add_event_listener_shim);
    let remove_event_listener = native_function(
        context,
        "removeEventListener",
        events::remove_event_listener_shim,
    );
    let dispatch_event = native_function(context, "dispatchEvent", events::dispatch_event_shim);
    let text_content_get = native_function(context, "textContent", text_content_get_shim);
    let text_content_set = native_function(context, "textContent", text_content_set_shim);
    let parent_node_get = native_function(context, "parentNode", parent_node_get_shim);
    let id_get = native_function(context, "id", id_get_shim);
    let id_set = native_function(context, "id", id_set_shim);
    let class_get = native_function(context, "className", class_get_shim);
    let class_set = native_function(context, "className", class_set_shim);
    let query_selector =
        native_function(context, "querySelector", crate::query::query_selector_shim);
    let query_selector_all = native_function(
        context,
        "querySelectorAll",
        crate::query::query_selector_all_shim,
    );
    let class_list_get = native_function(context, "classList", class_list_get_shim);
    let style_get = native_function(context, "style", style_get_shim);
    let child_nodes_get = native_function(context, "childNodes", child_nodes_get_shim);
    let children_get = native_function(context, "children", children_get_shim);
    let first_child_get = native_function(context, "firstChild", first_child_get_shim);
    let last_child_get = native_function(context, "lastChild", last_child_get_shim);
    let has_child_nodes = native_function(context, "hasChildNodes", has_child_nodes_shim);
    let next_sibling_get = native_function(context, "nextSibling", next_sibling_get_shim);
    let previous_sibling_get =
        native_function(context, "previousSibling", previous_sibling_get_shim);
    let parent_element_get = native_function(context, "parentElement", parent_element_get_shim);

    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(
            JsString::from("tagName"),
            JsString::from(tag_upper),
            Attribute::all(),
        )
        .property(JsString::from("nodeType"), 1u32, Attribute::all())
        .property(
            JsString::from("appendChild"),
            append_child,
            Attribute::all(),
        )
        .property(
            JsString::from("removeChild"),
            remove_child,
            Attribute::all(),
        )
        .property(
            JsString::from("getAttribute"),
            get_attribute,
            Attribute::all(),
        )
        .property(
            JsString::from("setAttribute"),
            set_attribute,
            Attribute::all(),
        )
        .property(
            JsString::from("hasAttribute"),
            has_attribute,
            Attribute::all(),
        )
        .property(
            JsString::from("removeAttribute"),
            remove_attribute,
            Attribute::all(),
        )
        .property(JsString::from("click"), click, Attribute::all())
        .property(
            JsString::from("addEventListener"),
            add_event_listener,
            Attribute::all(),
        )
        .property(
            JsString::from("removeEventListener"),
            remove_event_listener,
            Attribute::all(),
        )
        .property(
            JsString::from("dispatchEvent"),
            dispatch_event,
            Attribute::all(),
        )
        .property(
            JsString::from("querySelector"),
            query_selector,
            Attribute::all(),
        )
        .property(
            JsString::from("querySelectorAll"),
            query_selector_all,
            Attribute::all(),
        )
        .accessor(
            JsString::from("id"),
            Some(id_get),
            Some(id_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("className"),
            Some(class_get),
            Some(class_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("classList"),
            Some(class_list_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("style"),
            Some(style_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("textContent"),
            Some(text_content_get),
            Some(text_content_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("parentNode"),
            Some(parent_node_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("childNodes"),
            Some(child_nodes_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("children"),
            Some(children_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("firstChild"),
            Some(first_child_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("lastChild"),
            Some(last_child_get),
            None,
            Attribute::all(),
        )
        .property(
            JsString::from("hasChildNodes"),
            has_child_nodes,
            Attribute::all(),
        )
        .accessor(
            JsString::from("nextSibling"),
            Some(next_sibling_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("previousSibling"),
            Some(previous_sibling_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("parentElement"),
            Some(parent_element_get),
            None,
            Attribute::all(),
        );
    let element = initializer.build();
    element.set(JsString::from(DOM_STATE_PROPERTY), state, true, context)?;
    let class_list = build_class_list(context, element.clone())?;
    element.set(
        JsString::from(CLASS_LIST_PROPERTY),
        class_list,
        true,
        context,
    )?;
    let style = build_style(context, element.clone())?;
    element.set(JsString::from(STYLE_PROPERTY), style, true, context)?;
    Ok(element)
}

/// Builds one text node: the hidden state and the `textContent`/
/// `parentNode` accessors (the event trio stays element-only in v0 —
/// recorded).
pub(crate) fn build_text_node(context: &mut Context, text: String) -> JsResult<JsObject> {
    let state = ObjectInitializer::new(context)
        .property(
            JsString::from("kind"),
            JsString::from(KIND_TEXT),
            Attribute::all(),
        )
        .property(
            JsString::from("text"),
            JsString::from(text),
            Attribute::all(),
        )
        .property(JsString::from("parent"), JsValue::null(), Attribute::all())
        .build();
    let text_content_get = native_function(context, "textContent", text_content_get_shim);
    let text_content_set = native_function(context, "textContent", text_content_set_shim);
    let parent_node_get = native_function(context, "parentNode", parent_node_get_shim);
    let child_nodes_get = native_function(context, "childNodes", child_nodes_get_shim);
    let children_get = native_function(context, "children", children_get_shim);
    let first_child_get = native_function(context, "firstChild", first_child_get_shim);
    let last_child_get = native_function(context, "lastChild", last_child_get_shim);
    let has_child_nodes = native_function(context, "hasChildNodes", has_child_nodes_shim);
    let next_sibling_get = native_function(context, "nextSibling", next_sibling_get_shim);
    let previous_sibling_get =
        native_function(context, "previousSibling", previous_sibling_get_shim);
    let parent_element_get = native_function(context, "parentElement", parent_element_get_shim);
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(JsString::from("nodeType"), 3u32, Attribute::all())
        .accessor(
            JsString::from("textContent"),
            Some(text_content_get),
            Some(text_content_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("parentNode"),
            Some(parent_node_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("childNodes"),
            Some(child_nodes_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("children"),
            Some(children_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("firstChild"),
            Some(first_child_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("lastChild"),
            Some(last_child_get),
            None,
            Attribute::all(),
        )
        .property(
            JsString::from("hasChildNodes"),
            has_child_nodes,
            Attribute::all(),
        )
        .accessor(
            JsString::from("nextSibling"),
            Some(next_sibling_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("previousSibling"),
            Some(previous_sibling_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("parentElement"),
            Some(parent_element_get),
            None,
            Attribute::all(),
        );
    let node = initializer.build();
    node.set(JsString::from(DOM_STATE_PROPERTY), state, true, context)?;
    Ok(node)
}

/// Builds the `document` object: the pre-created body, the factory/query
/// methods, the `cookie` accessor, the `URL` and `baseURI` accessors
/// (the D94/D95 companions — the current document url / the api base
/// url), and the body→document parent link.
fn build_document(context: &mut Context) -> JsResult<JsObject> {
    let body = build_element(context, "BODY".to_owned())?;
    let state = ObjectInitializer::new(context)
        .property(
            JsString::from("kind"),
            JsString::from(KIND_DOCUMENT),
            Attribute::all(),
        )
        .property(JsString::from("parent"), JsValue::null(), Attribute::all())
        .build();
    let create_element = native_function(context, "createElement", create_element_shim);
    let create_text_node = native_function(context, "createTextNode", create_text_node_shim);
    let get_element_by_id = native_function(context, "getElementById", get_element_by_id_shim);
    let query_selector =
        native_function(context, "querySelector", crate::query::query_selector_shim);
    let query_selector_all = native_function(
        context,
        "querySelectorAll",
        crate::query::query_selector_all_shim,
    );
    let add_event_listener =
        native_function(context, "addEventListener", events::add_event_listener_shim);
    let remove_event_listener = native_function(
        context,
        "removeEventListener",
        events::remove_event_listener_shim,
    );
    let dispatch_event = native_function(context, "dispatchEvent", events::dispatch_event_shim);
    let cookie_get = native_function(context, "cookie", crate::cookie::cookie_get_shim);
    let cookie_set = native_function(context, "cookie", crate::cookie::cookie_set_shim);
    let url_get = native_function(context, "URL", document_url_get_shim);
    let base_uri_get = native_function(context, "baseURI", document_base_uri_get_shim);
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(JsString::from("nodeType"), 9u32, Attribute::all())
        .property(JsString::from("body"), body.clone(), Attribute::all())
        .property(
            JsString::from("createElement"),
            create_element,
            Attribute::all(),
        )
        .property(
            JsString::from("createTextNode"),
            create_text_node,
            Attribute::all(),
        )
        .property(
            JsString::from("getElementById"),
            get_element_by_id,
            Attribute::all(),
        )
        .property(
            JsString::from("querySelector"),
            query_selector,
            Attribute::all(),
        )
        .property(
            JsString::from("querySelectorAll"),
            query_selector_all,
            Attribute::all(),
        )
        .property(
            JsString::from("addEventListener"),
            add_event_listener,
            Attribute::all(),
        )
        .property(
            JsString::from("removeEventListener"),
            remove_event_listener,
            Attribute::all(),
        )
        .property(
            JsString::from("dispatchEvent"),
            dispatch_event,
            Attribute::all(),
        )
        .accessor(
            JsString::from("cookie"),
            Some(cookie_get),
            Some(cookie_set),
            Attribute::all(),
        )
        .accessor(JsString::from("URL"), Some(url_get), None, Attribute::all())
        .accessor(
            JsString::from("baseURI"),
            Some(base_uri_get),
            None,
            Attribute::all(),
        );
    let document = initializer.build();
    document.set(JsString::from(DOM_STATE_PROPERTY), state, true, context)?;
    let body_state = node_state(&body, context)?;
    body_state.set(
        JsString::from("parent"),
        JsValue::from(document.clone()),
        true,
        context,
    )?;
    Ok(document)
}

/// The `document.URL` getter: the current document url — the history
/// stack's current entry (the D94 observability source — the same
/// reader `location` rides, so push/replace url updates are observed).
/// Read as the raw string: an unbound realm reads the empty seed url
/// (the D94 posture — no parse/empty gate rides: unlike the D95
/// `location` components, `document.URL` never throws on an empty
/// url); a tampered history state fails closed (the D56 class — the
/// `read_current_entry_url` gates). Getter-only — the HTML spec's
/// readonly shape (the D93/D102 accessor semantics: a sloppy-mode
/// assignment is silently ignored, a strict-mode one a `TypeError`).
fn document_url_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    crate::cookie::require_document(this, context, "URL")?;
    let url = crate::history::read_current_entry_url(context)?;
    Ok(JsValue::from(JsString::from(url)))
}

/// The `document.baseURI` getter: the api base url — the D103 companion
/// (leg 96, D104). Reads the same source as `document.URL`: the history
/// stack's current entry (the D94 observability source — the same reader
/// `location` rides, so push/replace url updates are observed). The
/// read shape rides the D103 record: the raw string (an unbound realm
/// reads the empty seed url — the D94 posture; no parse/empty gate
/// rides), a tampered history state fails closed (the D56 class — the
/// `read_current_entry_url` gates), and the receiver gate rides the
/// cookie sibling (`require_document` — the third document-accessor
/// gate). Getter-only — the HTML spec's readonly shape (the D93/D102
/// accessor semantics: a sloppy-mode assignment is silently ignored, a
/// strict-mode one a `TypeError`). The `<base href>` element's resolved
/// url does not ride yet (no `<base>` modeling in the record — the
/// base uri equals the document url; the base element's semantics and
/// the resolution-base consumers are recorded future surfaces).
fn document_base_uri_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    crate::cookie::require_document(this, context, "baseURI")?;
    let url = crate::history::read_current_entry_url(context)?;
    Ok(JsValue::from(JsString::from(url)))
}

/// Removes `child` from `parent`'s children list (the move half of
/// `appendChild` and the whole of `removeChild`). Returns whether the child
/// was found; the list is rebuilt without it (arrays have no in-place
/// removal in the safe API — O(n), recorded).
fn detach(parent: &JsObject, child: &JsObject, context: &mut Context) -> JsResult<bool> {
    let state = node_state(parent, context)?;
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
    let mut found = None;
    for position in 0..length {
        // JS array lengths cap at 2^32-1, so the index always fits an i64.
        let value = kids.at(position as i64, context)?;
        let object = value
            .as_object()
            .ok_or_else(|| type_error("the DOM children list is malformed"))?;
        if object == *child {
            found = Some(position);
            break;
        }
    }
    let Some(found) = found else {
        return Ok(false);
    };
    let mut kept = Vec::new();
    for position in 0..length {
        if position == found {
            continue;
        }
        kept.push(kids.at(position as i64, context)?);
    }
    let replacement = JsArray::new(context)?;
    for value in kept {
        replacement.push(value, context)?;
    }
    state.set(
        JsString::from("kids"),
        JsObject::from(replacement),
        true,
        context,
    )?;
    Ok(true)
}

/// Pushes an array's children onto a walk stack in reverse, so a
/// pre-order stack pop visits them in document order.
pub(crate) fn push_children_in_reverse(
    array: &JsArray,
    stack: &mut Vec<JsObject>,
    context: &mut Context,
) -> JsResult<()> {
    let length = array.length(context)?;
    for position in (0..length).rev() {
        // JS array lengths cap at 2^32-1, so the index always fits an i64.
        let value = array.at(position as i64, context)?;
        let child = value
            .as_object()
            .ok_or_else(|| type_error("the DOM children list is malformed"))?;
        stack.push(child);
    }
    Ok(())
}

/// Collects the descendants' text in document order into `out` (the
/// iterative pre-order walk — no Rust recursion limit).
fn collect_text(root: &JsArray, out: &mut String, context: &mut Context) -> JsResult<()> {
    let mut stack = Vec::new();
    push_children_in_reverse(root, &mut stack, context)?;
    let mut steps = 0u64;
    while let Some(node) = stack.pop() {
        steps += 1;
        if steps > MAX_WALK_STEPS {
            return Err(type_error("the DOM tree walk hit its step cap"));
        }
        let state = node_state(&node, context)?;
        match state_kind(&state, context)? {
            KIND_TEXT => out.push_str(&state_text(&state, context)?),
            KIND_ELEMENT => {
                let kids = state_kids(&state, context)?;
                push_children_in_reverse(&kids, &mut stack, context)?;
            }
            _ => {
                return Err(type_error(
                    "the DOM tree contains a node that cannot carry text",
                ));
            }
        }
    }
    Ok(())
}

/// Builds a snapshot `JsArray` of `kids`' entries in list order. When
/// `element_only`, only the element children are kept (the `children`
/// filter — text children drop). Every entry must be a node object — a
/// non-object entry fails closed (the D56 tamper class). The snapshot is
/// a copy: mutating it never touches the tree (recorded: a static
/// snapshot, not a live `NodeList` — the D62 `querySelectorAll`
/// posture).
fn snapshot_kids(kids: &JsArray, element_only: bool, context: &mut Context) -> JsResult<JsArray> {
    let length = kids.length(context)?;
    let out = JsArray::new(context)?;
    for position in 0..length {
        let value = kids.at(position as i64, context)?;
        let object = value
            .as_object()
            .ok_or_else(|| type_error("the DOM children list is malformed"))?;
        if element_only {
            let state = node_state(&object, context)?;
            if state_kind(&state, context)? != KIND_ELEMENT {
                continue;
            }
        }
        out.push(object, context)?;
    }
    Ok(out)
}

/// Sibling navigation: the node's adjacent sibling in the parent's kids
/// list (`offset` +1 = next, −1 = previous), or `null` at the ends, when
/// the node is detached, or when the parent carries no kids list (the
/// `document`). A node whose parent link is set but that is absent from
/// the parent's kids list is a malformed tree — fail closed (the D56
/// class); a non-object kids entry fails closed likewise.
fn sibling_at(this: &JsValue, offset: i64, who: &str, context: &mut Context) -> JsResult<JsValue> {
    let (node, state, _kind) = require_tree_node(this, who, context)?;
    let Some(parent) = state_parent(&state, context)? else {
        return Ok(JsValue::null());
    };
    let parent_state = node_state(&parent, context)?;
    let Some(kids) = state_kids_opt(&parent_state, context)? else {
        return Ok(JsValue::null());
    };
    let length = kids.length(context)?;
    let mut found: Option<u64> = None;
    for position in 0..length {
        let value = kids.at(position as i64, context)?;
        let object = value
            .as_object()
            .ok_or_else(|| type_error("the DOM children list is malformed"))?;
        if object == node {
            found = Some(position);
            break;
        }
    }
    let Some(found) = found else {
        return Err(type_error(
            "the DOM node is not in its parent's children list",
        ));
    };
    let target = found as i64 + offset;
    if target < 0 || target >= length as i64 {
        return Ok(JsValue::null());
    }
    let value = kids.at(target, context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the DOM children list is malformed"))?;
    Ok(JsValue::from(object))
}

/// The `document.createElement(tag)` method: builds one element node. The
/// tag must be a non-empty string (fail-closed — the browser
/// InvalidCharacterError taxonomy is a recorded refinement); the tag name
/// is uppercased (the browser `tagName` semantics).
fn create_element_shim(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let tag = require_string(args.get_or_undefined(0), "createElement")?;
    if tag.is_empty() {
        return Err(type_error("createElement expects a non-empty tag name"));
    }
    Ok(JsValue::from(build_element(context, tag)?))
}

/// The `document.createTextNode(text)` method: builds one text node. The
/// text must be a string (fail-closed); an empty text is allowed (the
/// browser behaviour).
fn create_text_node_shim(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let text = require_string(args.get_or_undefined(0), "createTextNode")?;
    Ok(JsValue::from(build_text_node(context, text)?))
}

/// The `document.getElementById(id)` method: the iterative pre-order search
/// over the body subtree. The id must be a string (fail-closed); a missing
/// match reads `null` (the browser behaviour); object identity is kept (the
/// stored child objects are returned, never rebuilt).
fn get_element_by_id_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let id = require_string(args.get_or_undefined(0), "getElementById")?;
    let document = this
        .as_object()
        .ok_or_else(|| type_error("getElementById called without a document"))?;
    let body = document
        .get(JsString::from("body"), context)?
        .as_object()
        .ok_or_else(|| type_error("the document body is malformed"))?;

    let mut stack = vec![body];
    let mut steps = 0u64;
    while let Some(node) = stack.pop() {
        steps += 1;
        if steps > MAX_WALK_STEPS {
            return Err(type_error("the DOM tree walk hit its step cap"));
        }
        let state = node_state(&node, context)?;
        if state_kind(&state, context)? != KIND_ELEMENT {
            continue;
        }
        let attrs = state_attrs(&state, context)?;
        let id_value = attrs.get(JsString::from("id"), context)?;
        if !id_value.is_undefined() {
            let text = id_value
                .as_string()
                .ok_or_else(|| type_error("the attribute value is malformed"))?;
            if text.to_std_string_lossy() == id {
                return Ok(JsValue::from(node));
            }
        }
        let kids = state_kids(&state, context)?;
        push_children_in_reverse(&kids, &mut stack, context)?;
    }
    Ok(JsValue::null())
}

/// The `element.appendChild(child)` method: links `child` as the parent's
/// last child and returns it. One parent per node — the child is detached
/// from its old parent first (the move). A node cannot be appended to
/// itself or into its own descendant (v0 fails closed instead of building
/// a cycle — recorded). The child must carry DOM state and not be the
/// document (fail-closed).
fn append_child_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parent = require_element(this, context, "appendChild")?;
    let child = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| type_error("appendChild expects an element or a text node"))?;
    require_node(&child, context, "appendChild")?;

    if child == parent {
        return Err(type_error("a node cannot be appended to itself"));
    }
    let mut current = Some(parent.clone());
    let mut steps = 0u64;
    while let Some(node) = current {
        steps += 1;
        if steps > MAX_WALK_STEPS {
            return Err(type_error("the DOM parent chain is malformed"));
        }
        if node == child {
            return Err(type_error(
                "a node cannot be appended into its own descendant",
            ));
        }
        let state = node_state(&node, context)?;
        current = state_parent(&state, context)?;
    }

    let child_state = node_state(&child, context)?;
    if let Some(old_parent) = state_parent(&child_state, context)? {
        detach(&old_parent, &child, context)?;
    }

    let parent_state = node_state(&parent, context)?;
    let kids = state_kids(&parent_state, context)?;
    kids.push(child.clone(), context)?;
    child_state.set(
        JsString::from("parent"),
        JsValue::from(parent),
        true,
        context,
    )?;
    Ok(JsValue::from(child))
}

/// The `element.removeChild(child)` method: unlinks `child` (a current
/// child — fail-closed otherwise) and returns it.
fn remove_child_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parent = require_element(this, context, "removeChild")?;
    let child = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| type_error("removeChild expects an element or a text node"))?;
    require_node(&child, context, "removeChild")?;
    if !detach(&parent, &child, context)? {
        return Err(type_error(
            "removeChild expects one of the element's children",
        ));
    }
    let child_state = node_state(&child, context)?;
    child_state.set(JsString::from("parent"), JsValue::null(), true, context)?;
    Ok(JsValue::from(child))
}

/// The `element.getAttribute(name)` method: the attribute value or `null`
/// when absent (the browser behaviour). Fail-closed on a non-string name
/// or a tampered non-string value.
fn get_attribute_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_element(this, context, "getAttribute")?;
    let name = require_string(args.get_or_undefined(0), "getAttribute")?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    let value = attrs.get(JsString::from(name), context)?;
    if value.is_undefined() {
        return Ok(JsValue::null());
    }
    if !value.is_string() {
        return Err(type_error("the attribute value is malformed"));
    }
    Ok(value)
}

/// The `element.setAttribute(name, value)` method: stores the value under
/// the name. Fail-closed on a non-string name or value (the browser
/// coercion is a recorded refinement).
fn set_attribute_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_element(this, context, "setAttribute")?;
    let name = require_string(args.get_or_undefined(0), "setAttribute")?;
    let value = args.get_or_undefined(1);
    if !value.is_string() {
        return Err(type_error("setAttribute expects a string value"));
    }
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    attrs.set(JsString::from(name), value.clone(), true, context)?;
    Ok(JsValue::undefined())
}

/// The `element.hasAttribute(name)` method: whether the attribute is
/// present. Fail-closed on a non-string name.
fn has_attribute_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_element(this, context, "hasAttribute")?;
    let name = require_string(args.get_or_undefined(0), "hasAttribute")?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    let value = attrs.get(JsString::from(name), context)?;
    Ok(JsValue::from(!value.is_undefined()))
}

/// The `element.removeAttribute(name)` method: drops the attribute. An
/// absent attribute is a no-op (the browser behaviour — no throw).
fn remove_attribute_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_element(this, context, "removeAttribute")?;
    let name = require_string(args.get_or_undefined(0), "removeAttribute")?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    attrs.delete_property_or_throw(JsString::from(name), context)?;
    Ok(JsValue::undefined())
}

/// The `element.click()` method: dispatches one bubbling, cancelable
/// `click` event over the element (the browser semantics; v0 dispatch is
/// single-target, so `bubbles` is inert — recorded) and returns
/// `undefined`. This is the script-side button-activation primitive (D58).
fn click_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let element = require_element(this, context, "click")?;
    let event = events::make_event(context, "click".to_owned(), true, true, false, None)?;
    events::dispatch_event_object(context, &element, &event)?;
    Ok(JsValue::undefined())
}

/// The `textContent` getter: the concatenated descendant text in document
/// order (elements) or the node's own data (text nodes).
fn text_content_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let node = this
        .as_object()
        .ok_or_else(|| type_error("textContent called without a node"))?;
    let state = node_state(&node, context)?;
    match state_kind(&state, context)? {
        KIND_TEXT => Ok(JsValue::from(JsString::from(state_text(&state, context)?))),
        KIND_ELEMENT => {
            let kids = state_kids(&state, context)?;
            let mut text = String::new();
            collect_text(&kids, &mut text, context)?;
            Ok(JsValue::from(JsString::from(text)))
        }
        _ => Err(type_error("textContent requires an element or a text node")),
    }
}

/// The `textContent` setter: an element replaces its children with one text
/// node (the browser behaviour); a text node sets its own data. Fail-closed
/// on a non-string value (the browser coercion is a recorded refinement).
fn text_content_set_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let node = this
        .as_object()
        .ok_or_else(|| type_error("textContent called without a node"))?;
    let state = node_state(&node, context)?;
    let kind = state_kind(&state, context)?;
    let value = args.get_or_undefined(0);
    if !value.is_string() {
        return Err(type_error("textContent expects a string"));
    }
    let text = value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default();
    match kind {
        KIND_TEXT => {
            state.set(JsString::from("text"), JsString::from(text), true, context)?;
        }
        KIND_ELEMENT => {
            let replacement = JsArray::new(context)?;
            state.set(
                JsString::from("kids"),
                JsObject::from(replacement),
                true,
                context,
            )?;
            if !text.is_empty() {
                let text_node = build_text_node(context, text)?;
                let text_state = node_state(&text_node, context)?;
                text_state.set(
                    JsString::from("parent"),
                    JsValue::from(node.clone()),
                    true,
                    context,
                )?;
                let kids = state_kids(&state, context)?;
                kids.push(text_node, context)?;
            }
        }
        _ => return Err(type_error("textContent requires an element or a text node")),
    }
    Ok(JsValue::undefined())
}

/// The `parentNode` getter: the node's parent or `null` when detached.
fn parent_node_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let node = this
        .as_object()
        .ok_or_else(|| type_error("parentNode called without a node"))?;
    let state = node_state(&node, context)?;
    match state_parent(&state, context)? {
        Some(parent) => Ok(JsValue::from(parent)),
        None => Ok(JsValue::null()),
    }
}

// --- node tree traversal reads (leg 97, D105 — the D58 list's
// read-only tree-structure family over the hidden kids/parent state) ---

/// The `childNodes` getter: a snapshot of every child in document order
/// (an element) — `null` on a text node, which carries no children.
fn child_nodes_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_node, state, kind) = require_tree_node(this, "childNodes", context)?;
    if kind == KIND_TEXT {
        return Ok(JsValue::null());
    }
    let kids = state_kids(&state, context)?;
    let snapshot = snapshot_kids(&kids, false, context)?;
    Ok(JsValue::from(JsObject::from(snapshot)))
}

/// The `children` getter: a snapshot of the element children only (the
/// `children` filter — text children drop) — `null` on a text node.
fn children_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_node, state, kind) = require_tree_node(this, "children", context)?;
    if kind == KIND_TEXT {
        return Ok(JsValue::null());
    }
    let kids = state_kids(&state, context)?;
    let snapshot = snapshot_kids(&kids, true, context)?;
    Ok(JsValue::from(JsObject::from(snapshot)))
}

/// The `firstChild`/`lastChild` reader: `edge` 0 = first, −1 = last.
/// `null` on a text node or an empty kids list; a non-object entry
/// fails closed (the D56 tamper class).
fn edge_child_get_shim(
    this: &JsValue,
    edge: i64,
    who: &str,
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_node, state, kind) = require_tree_node(this, who, context)?;
    if kind == KIND_TEXT {
        return Ok(JsValue::null());
    }
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
    if length == 0 {
        return Ok(JsValue::null());
    }
    let index = if edge == 0 { 0_i64 } else { length as i64 - 1 };
    let value = kids.at(index, context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the DOM children list is malformed"))?;
    Ok(JsValue::from(object))
}

/// The `firstChild` getter: the first child or `null` when empty.
fn first_child_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    edge_child_get_shim(this, 0, "firstChild", context)
}

/// The `lastChild` getter: the last child or `null` when empty.
fn last_child_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    edge_child_get_shim(this, -1, "lastChild", context)
}

/// The `hasChildNodes` getter: whether the node carries any children
/// (`false` on a text node, which never does).
fn has_child_nodes_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_node, state, kind) = require_tree_node(this, "hasChildNodes", context)?;
    if kind == KIND_TEXT {
        return Ok(JsValue::from(false));
    }
    let kids = state_kids(&state, context)?;
    Ok(JsValue::from(kids.length(context)? > 0))
}

/// The `nextSibling` getter: the next sibling or `null` at the end.
fn next_sibling_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    sibling_at(this, 1, "nextSibling", context)
}

/// The `previousSibling` getter: the previous sibling or `null` at the
/// start.
fn previous_sibling_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    sibling_at(this, -1, "previousSibling", context)
}

/// The `parentElement` getter: the parent when it is an element, `null`
/// when the parent is the `document` or the node is detached (the
/// sibling of `parentNode`, which reads the raw parent link).
fn parent_element_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_node, state, _kind) = require_tree_node(this, "parentElement", context)?;
    match state_parent(&state, context)? {
        Some(parent) => {
            let parent_state = node_state(&parent, context)?;
            if state_kind(&parent_state, context)? == KIND_ELEMENT {
                Ok(JsValue::from(parent))
            } else {
                Ok(JsValue::null())
            }
        }
        None => Ok(JsValue::null()),
    }
}

/// The `id` getter: the reflected `id` attribute (`""` when absent).
fn id_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    reflected_get(this, context, "id", "id")
}

/// The `id` setter: writes the reflected `id` attribute. Fail-closed on a
/// non-string (the browser coercion is a recorded refinement).
fn id_set_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    reflected_set(this, args, context, "id", "id")
}

/// The `className` getter: the reflected `class` attribute (`""` when
/// absent).
fn class_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    reflected_get(this, context, "className", "class")
}

/// The `className` setter: writes the reflected `class` attribute.
fn class_set_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    reflected_set(this, args, context, "className", "class")
}

/// The reflected-attribute getter shared by `id`/`className`.
fn reflected_get(
    this: &JsValue,
    context: &mut Context,
    property: &str,
    attribute: &str,
) -> JsResult<JsValue> {
    let element = require_element(this, context, property)?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    let value = attrs.get(JsString::from(attribute), context)?;
    if value.is_undefined() {
        return Ok(JsValue::from(JsString::from("")));
    }
    if !value.is_string() {
        return Err(type_error("the attribute value is malformed"));
    }
    Ok(value)
}

/// The reflected-attribute setter shared by `id`/`className`.
fn reflected_set(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
    property: &str,
    attribute: &str,
) -> JsResult<JsValue> {
    let element = require_element(this, context, property)?;
    let value = args.get_or_undefined(0);
    if !value.is_string() {
        return Err(type_error(format!("{property} expects a string")));
    }
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    attrs.set(JsString::from(attribute), value.clone(), true, context)?;
    Ok(JsValue::undefined())
}

#[cfg(test)]
mod tests {
    use crate::{JsEngine, ScriptError, engine::ScriptValue};

    /// The error's rendered message — every seam error must carry one.
    fn message(error: &ScriptError) -> String {
        error.to_string()
    }

    #[test]
    fn should_expose_a_document_object_with_a_body_element_when_installed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("typeof document")
                .expect("valid source evaluates"),
            ScriptValue::String("object".to_owned()),
            "the document global is installed"
        );
        assert_eq!(
            engine
                .evaluate("document.body.nodeType + ',' + document.body.tagName")
                .expect("valid source evaluates"),
            ScriptValue::String("1,BODY".to_owned()),
            "the body is a pre-created element node"
        );
        assert_eq!(
            engine
                .evaluate("document.nodeType + ',' + (document.body.parentNode === document)")
                .expect("valid source evaluates"),
            ScriptValue::String("9,true".to_owned()),
            "the document carries nodeType 9 and is the body's parent"
        );
    }

    #[test]
    fn should_alias_the_window_to_the_global_object_when_installed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("window === globalThis")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "window aliases the realm's global object"
        );
    }

    #[test]
    fn should_create_elements_with_uppercase_tag_names_when_create_element_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.tagName + ',' + el.nodeType"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("DIV,1".to_owned()),
            "HTML tag names are uppercased (the browser tagName semantics)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_create_element_tag_is_not_a_string() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.createElement(42);")
            .expect_err("a non-string tag fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("createElement"),
            "the failure names the binding, got {error:?}"
        );
        let error = engine
            .evaluate("document.createElement('');")
            .expect_err("an empty tag fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_append_a_child_and_report_its_parent_when_append_child_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('p'); \
                     var returned = document.body.appendChild(el); \
                     (returned === el) + ',' + (el.parentNode === document.body)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true".to_owned()),
            "appendChild returns the child and links the parent"
        );
    }

    #[test]
    fn should_move_a_child_to_the_new_parent_when_it_is_appended_again() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var a = document.createElement('a'); a.textContent = 'x'; \
                     var p1 = document.createElement('div'); \
                     var p2 = document.createElement('div'); \
                     document.body.appendChild(p1); \
                     document.body.appendChild(p2); \
                     p1.appendChild(a); \
                     p2.appendChild(a); \
                     (a.parentNode === p2) + ',' + p1.textContent"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,".to_owned()),
            "a node has one parent — appendChild moves it out of the old parent"
        );
    }

    #[test]
    fn should_fail_closed_when_append_child_receives_a_non_node() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.body.appendChild(42);")
            .expect_err("a non-object child fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate("document.body.appendChild({});")
            .expect_err("an object without DOM state fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_detach_a_child_when_remove_child_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var t = document.createTextNode('z'); \
                     p.appendChild(t); \
                     var returned = p.removeChild(t); \
                     (returned === t) + ',' + (t.parentNode === null) + ',' + p.textContent"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,".to_owned()),
            "removeChild returns the child, unlinks it, and drops its text"
        );
    }

    #[test]
    fn should_fail_closed_when_remove_child_receives_a_non_child() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var a = document.createElement('div'); \
                 var b = document.createElement('div'); \
                 document.body.appendChild(a); \
                 document.body.removeChild(b);",
            )
            .expect_err("a non-child fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_round_trip_attributes_when_the_attribute_methods_run() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('class', 'x'); \
                     var got = el.getAttribute('class'); \
                     var has = el.hasAttribute('class'); \
                     el.removeAttribute('class'); \
                     got + ',' + has + ',' + el.hasAttribute('class') + ',' \
                         + (el.getAttribute('class') === null) + ',' \
                         + (el.getAttribute('missing') === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("x,true,false,true,true".to_owned()),
            "the attribute round trip: set, get, has, remove, missing reads null"
        );
    }

    #[test]
    fn should_fail_closed_when_an_attribute_name_or_value_is_not_a_string() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("var el = document.createElement('div'); el.setAttribute(42, 'x');")
            .expect_err("a non-string name fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate("var el = document.createElement('div'); el.setAttribute('a', 42);")
            .expect_err("a non-string value fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_read_and_write_text_content_when_the_accessor_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var outer = document.createElement('div'); \
                     outer.textContent = 'x'; \
                     var inner = document.createElement('span'); \
                     outer.appendChild(inner); \
                     inner.textContent = 'y'; \
                     outer.textContent"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("xy".to_owned()),
            "the getter concatenates the descendant text in document order"
        );
    }

    #[test]
    fn should_replace_children_with_a_single_text_node_when_text_content_is_set() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.textContent = 'a'; \
                     el.textContent = 'b'; \
                     el.appendChild(document.createTextNode('c')); \
                     el.textContent"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("bc".to_owned()),
            "each set replaces the children with one text node"
        );
    }

    #[test]
    fn should_fail_closed_when_text_content_is_set_to_a_non_string() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("var el = document.createElement('div'); el.textContent = 42;")
            .expect_err("a non-string textContent fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_reflect_id_and_class_name_to_attributes_when_the_accessors_run() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.id = 'x'; \
                     el.className = 'c'; \
                     el.id + ',' + el.className + ',' + el.getAttribute('id') + ',' \
                         + el.getAttribute('class')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("x,c,x,c".to_owned()),
            "the reflected attributes land under their HTML names"
        );
    }

    #[test]
    fn should_mutate_the_class_attribute_when_class_list_methods_run() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.classList.add('a', 'b'); \
                     el.classList.add('a'); \
                     var added = el.className + ',' + el.classList.length + ',' + \
                         el.classList.contains('b') + ',' + el.classList.item(1) + ',' + \
                         el.classList.toString(); \
                     el.classList.remove('a'); \
                     var removed = el.className + ',' + el.classList.length + ',' + \
                         el.classList.contains('a'); \
                     el.classList.toggle('c'); \
                     var on = el.className + ',' + el.classList.contains('c'); \
                     el.classList.toggle('c'); \
                     var off = el.className + ',' + el.classList.contains('c'); \
                     added + '|' + removed + '|' + on + '|' + off"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("a b,2,true,b,a b|b,1,false|b c,true|b,false".to_owned()),
            "add/remove/toggle mutate the reflected class attribute in place"
        );
    }

    #[test]
    fn should_keep_class_list_identity_when_the_accessor_runs_repeatedly() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.classList === el.classList"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the classList accessor returns one stable object per element"
        );
    }

    #[test]
    fn should_throw_a_syntax_error_when_a_class_list_token_is_invalid() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for token in ["''", "'a b'", "'\\t'", "'\\n'"] {
            let error = engine
                .evaluate(&format!(
                    "var el = document.createElement('div'); \
                     try {{ el.classList.add({token}); 'no throw' }} \
                     catch (error) {{ error.name }}"
                ))
                .expect("the probe evaluates");
            assert_eq!(
                error,
                ScriptValue::String("SyntaxError".to_owned()),
                "token {token:?} must throw the browser's SyntaxError shape"
            );
        }
    }

    #[test]
    fn should_replace_and_index_tokens_when_replace_and_item_run() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.className = 'a b c'; \
                     var replaced = el.classList.replace('b', 'x') + ',' + el.className + ',' + \
                         el.classList.item(0) + ',' + el.classList.item(2) + ',' + \
                         el.classList.item(3) + ',' + el.classList.replace('z', 'y'); \
                     el.classList.replace('a', 'c'); \
                     replaced + '|' + el.className"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,a x c,a,c,null,false|x c".to_owned()),
            "replace swaps in place (or drops the old token) and item reads by index"
        );
    }

    #[test]
    fn should_honour_the_toggle_force_argument_when_toggle_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.classList.toggle('a', true) + ',' + el.className + ',' + \
                         el.classList.toggle('a', true) + ',' + \
                         el.classList.toggle('a', false) + ',' + el.className + ',' + \
                         el.classList.toggle('b', false) + ',' + el.className"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,a,true,false,,false,".to_owned()),
            "force pins the outcome instead of flipping it"
        );
    }

    #[test]
    fn should_fail_closed_when_a_class_list_argument_is_not_a_string() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var el = document.createElement('div'); \
                 el.classList.add(42)",
            )
            .expect_err("a non-string token fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_a_class_list_method_is_borrowed_off_its_object() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var el = document.createElement('div'); \
                 el.classList.add.call({}, 'x')",
            )
            .expect_err("a borrowed classList method fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_find_elements_by_id_and_keep_identity_when_get_element_by_id_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('id', 'x'); \
                     var outer = document.createElement('div'); \
                     document.body.appendChild(outer); \
                     outer.appendChild(el); \
                     var deep = document.createElement('b'); \
                     deep.setAttribute('id', 'd'); \
                     outer.appendChild(deep); \
                     document.body.setAttribute('id', 'b'); \
                     (document.getElementById('x') === el) + ',' + \
                         (document.getElementById('x') === el) + ',' + \
                         (document.getElementById('d') === deep) + ',' + \
                         (document.getElementById('nope') === null) + ',' + \
                         (document.getElementById('b') === document.body)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true,true".to_owned()),
            "the search finds nested elements, keeps object identity, and includes the body"
        );
    }

    #[test]
    fn should_fail_closed_when_the_get_element_by_id_argument_is_not_a_string() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.getElementById(42);")
            .expect_err("a non-string id fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_use_elements_as_event_targets_when_listeners_are_registered_on_them() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('button'); \
                     var got = ''; \
                     var global = ''; \
                     el.addEventListener('click', function (e) { \
                         got = e.type + ',' + (this === el) + ',' + (e.target === el); \
                     }); \
                     addEventListener('click', function () { global = 'fired'; }); \
                     el.dispatchEvent(new Event('click')); \
                     got + '|' + global"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("click,true,true|".to_owned()),
            "the element is its own event target — the global target stays untouched"
        );
    }

    #[test]
    fn should_dispatch_a_click_event_when_click_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('button'); \
                     var got = ''; \
                     el.addEventListener('click', function (e) { \
                         e.preventDefault(); \
                         got = e.type + ',' + e.bubbles + ',' + e.defaultPrevented; \
                     }); \
                     var returned = el.click(); \
                     got + ',' + (returned === undefined)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("click,true,true,true".to_owned()),
            "click() dispatches a bubbling, cancelable click and returns undefined"
        );
    }

    #[test]
    fn should_create_text_nodes_and_read_their_text_content() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var t = document.createTextNode('hi'); \
                     var el = document.createElement('div'); \
                     el.appendChild(t); \
                     t.nodeType + ',' + t.textContent + ',' + el.textContent"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("3,hi,hi".to_owned()),
            "text nodes carry their data and contribute to the element text"
        );
    }

    #[test]
    fn should_expose_the_parent_node_on_text_nodes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var t = document.createTextNode('x'); \
                     var before = t.parentNode; \
                     el.appendChild(t); \
                     (before === null) + ',' + (t.parentNode === el)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true".to_owned()),
            "a detached text node has no parent; appending links it"
        );
    }

    #[test]
    fn should_fail_closed_when_the_hidden_dom_state_is_malformed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var el = document.createElement('div'); \
                 el.__rowser_script_dom = 42; \
                 el.getAttribute('class');",
            )
            .expect_err("a tampered state fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate(
                "var el = document.createElement('div'); \
                 el.__rowser_script_dom = {}; \
                 el.hasAttribute('class');",
            )
            .expect_err("a stateless record fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_keep_listener_stores_per_element_when_two_elements_listen() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var a = document.createElement('div'); \
                     var b = document.createElement('div'); \
                     var na = 0; var nb = 0; \
                     a.addEventListener('x', function () { na += 1; }); \
                     b.addEventListener('x', function () { nb += 1; }); \
                     a.dispatchEvent(new Event('x')); \
                     na + ',' + nb"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1,0".to_owned()),
            "the per-target listener store keeps the two elements independent"
        );
    }

    #[test]
    fn should_expose_the_event_trio_on_document_when_installed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "typeof document.addEventListener + ',' + \
                     typeof document.removeEventListener + ',' + \
                     typeof document.dispatchEvent"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("function,function,function".to_owned()),
            "the document carries the same event trio as every element"
        );
    }

    #[test]
    fn should_dispatch_events_when_document_is_the_target() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var got = ''; \
                     document.addEventListener('x', function (e) { \
                         got = e.type + ',' + (this === document) + ',' + \
                             (e.target === document) + ',' + (e.currentTarget === document); \
                     }); \
                     document.dispatchEvent(new Event('x')); \
                     got"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("x,true,true,true".to_owned()),
            "the document is a full event target — this/target/currentTarget all name it"
        );
    }

    #[test]
    fn should_run_document_delegation_listeners_in_phase_order() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     document.body.appendChild(el); \
                     var order = ''; \
                     document.addEventListener('x', function () { order += 'capture,'; }, true); \
                     document.addEventListener('x', function () { order += 'bubble'; }); \
                     el.addEventListener('x', function () { order += 'target,'; }); \
                     el.dispatchEvent(new Event('x', { bubbles: true })); \
                     order"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("capture,target,bubble".to_owned()),
            "the document's capture listener runs before the target and its bubble listener after"
        );
    }

    #[test]
    fn should_remove_a_document_listener_when_remove_event_listener_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var n = 0; \
                     var f = function () { n += 1; }; \
                     document.addEventListener('x', f); \
                     document.removeEventListener('x', f); \
                     document.dispatchEvent(new Event('x')); \
                     String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("0".to_owned()),
            "removeEventListener removes the document registration"
        );
    }

    #[test]
    fn should_keep_document_and_window_listener_stores_separate() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var dn = 0; var wn = 0; \
                     document.addEventListener('x', function () { dn += 1; }); \
                     window.addEventListener('x', function () { wn += 1; }); \
                     var el = document.createElement('div'); \
                     document.body.appendChild(el); \
                     el.dispatchEvent(new Event('x', { bubbles: true })); \
                     dn + ',' + wn"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1,1".to_owned()),
            "the document and the window are separate targets on one propagation path"
        );
    }

    #[test]
    fn should_fail_closed_when_a_document_listener_callback_is_not_callable() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.addEventListener('x', 42);")
            .expect_err("a non-callable callback fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("addEventListener"),
            "the failure names the binding, got {error:?}"
        );
    }

    fn bound_engine(url: &str) -> JsEngine {
        let mut engine = JsEngine::new().expect("the engine builds");
        let parsed = rowser_net::Url::parse(url).expect("the test url parses");
        engine
            .bind_history(Some(&parsed))
            .expect("the binding resolves");
        engine
    }

    #[test]
    fn should_read_the_bound_document_url() {
        let mut engine = bound_engine("http://a.com/dir/page?q=1#frag");
        assert_eq!(
            engine
                .evaluate("document.URL")
                .expect("valid source evaluates"),
            ScriptValue::String("http://a.com/dir/page?q=1#frag".to_owned()),
            "the bound document url reads as the D65 serialization"
        );
    }

    #[test]
    fn should_read_an_empty_document_url_when_unbound() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("document.URL")
                .expect("valid source evaluates"),
            ScriptValue::String(String::new()),
            "the unbound realm seeds the empty url (the D94 posture)"
        );
    }

    #[test]
    fn should_observe_the_pushstate_and_replacestate_url_updates() {
        let mut engine = bound_engine("http://a.com/");
        engine
            .evaluate(
                "history.pushState(null, '', '/next'); \
                 window.__pushed = document.URL; \
                 history.replaceState(null, '', '/replaced'); \
                 window.__replaced = document.URL;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__pushed").expect("valid source"),
            ScriptValue::String("http://a.com/next".to_owned()),
            "pushState updates the document url (the D94 observability)"
        );
        assert_eq!(
            engine.evaluate("window.__replaced").expect("valid source"),
            ScriptValue::String("http://a.com/replaced".to_owned()),
            "replaceState updates the document url"
        );
    }

    #[test]
    fn should_agree_with_location_href() {
        let mut engine = bound_engine("http://a.com/dir/page?q=1#frag");
        assert_eq!(
            engine
                .evaluate("document.URL === location.href")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the document url and location.href read the same source"
        );
    }

    #[test]
    fn should_be_getter_only_sloppy_ignored_and_strict_throwing() {
        let mut engine = bound_engine("http://a.com/");
        engine
            .evaluate("document.URL = 'http://evil.example/'; window.__url = document.URL;")
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__url").expect("valid source"),
            ScriptValue::String("http://a.com/".to_owned()),
            "a sloppy-mode assignment is silently ignored (the D93/D102 accessor shape)"
        );
        let error = engine
            .evaluate("'use strict'; document.URL = 'http://evil.example/';")
            .expect_err("a strict-mode assignment throws");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_on_a_tampered_history_state() {
        // The D56 tamper class: the history stack/index/entries are
        // host-written; a tampered field fails the read closed rather
        // than serving a wrong url.
        let sources = [
            "history.__rowser_script_history_stack[0].__rowser_script_history_entry_url = 42; document.URL;",
            "history.__rowser_script_history_stack = 42; document.URL;",
            "history.__rowser_script_history_index = -1; document.URL;",
            "delete window.history; document.URL;",
        ];
        for source in sources {
            let mut engine = bound_engine("http://a.com/");
            let error = engine
                .evaluate(source)
                .expect_err(&format!("{source} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_fail_closed_on_a_borrowed_url_receiver() {
        let mut engine = bound_engine("http://a.com/");
        let error = engine
            .evaluate(
                "var get = Object.getOwnPropertyDescriptor(document, 'URL').get; \
                 get.call({});",
            )
            .expect_err("a borrowed receiver fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    // --- document.baseURI (the D103 companion — leg 96, D104) ---

    #[test]
    fn should_read_the_bound_document_base_uri() {
        let mut engine = bound_engine("http://a.com/dir/page?q=1#frag");
        assert_eq!(
            engine
                .evaluate("document.baseURI")
                .expect("valid source evaluates"),
            ScriptValue::String("http://a.com/dir/page?q=1#frag".to_owned()),
            "the bound document base url reads as the D65 serialization"
        );
    }

    #[test]
    fn should_read_an_empty_document_base_uri_when_unbound() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("document.baseURI")
                .expect("valid source evaluates"),
            ScriptValue::String(String::new()),
            "the unbound realm seeds the empty url (the D94 posture — the D103 raw-string shape)"
        );
    }

    #[test]
    fn should_observe_the_pushstate_and_replacestate_url_updates_through_base_uri() {
        let mut engine = bound_engine("http://a.com/");
        engine
            .evaluate(
                "history.pushState(null, '', '/next'); \
                 window.__pushed = document.baseURI; \
                 history.replaceState(null, '', '/replaced'); \
                 window.__replaced = document.baseURI;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__pushed").expect("valid source"),
            ScriptValue::String("http://a.com/next".to_owned()),
            "pushState updates the base uri (the D94 observability — the same reader document.URL rides)"
        );
        assert_eq!(
            engine.evaluate("window.__replaced").expect("valid source"),
            ScriptValue::String("http://a.com/replaced".to_owned()),
            "replaceState updates the base uri"
        );
    }

    #[test]
    fn should_agree_with_document_url_when_no_base_element_exists() {
        let mut engine = bound_engine("http://a.com/dir/page?q=1#frag");
        assert_eq!(
            engine
                .evaluate("document.baseURI === document.URL && document.baseURI === location.href")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "without a <base> element the base uri, the document url, and location.href read the same source"
        );
    }

    #[test]
    fn should_be_getter_only_for_base_uri_sloppy_ignored_and_strict_throwing() {
        let mut engine = bound_engine("http://a.com/");
        engine
            .evaluate(
                "document.baseURI = 'http://evil.example/'; window.__base = document.baseURI;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__base").expect("valid source"),
            ScriptValue::String("http://a.com/".to_owned()),
            "a sloppy-mode assignment is silently ignored (the D93/D102/D103 accessor shape)"
        );
        let error = engine
            .evaluate("'use strict'; document.baseURI = 'http://evil.example/';")
            .expect_err("a strict-mode assignment throws");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_on_a_tampered_history_state_for_base_uri() {
        // The D56 tamper class: the history stack/index/entries are
        // host-written; a tampered field fails the read closed rather
        // than serving a wrong url (the D103 sibling table).
        let sources = [
            "history.__rowser_script_history_stack[0].__rowser_script_history_entry_url = 42; document.baseURI;",
            "history.__rowser_script_history_stack = 42; document.baseURI;",
            "history.__rowser_script_history_index = -1; document.baseURI;",
            "delete window.history; document.baseURI;",
        ];
        for source in sources {
            let mut engine = bound_engine("http://a.com/");
            let error = engine
                .evaluate(source)
                .expect_err(&format!("{source} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_fail_closed_on_a_borrowed_base_uri_receiver() {
        let mut engine = bound_engine("http://a.com/");
        let error = engine
            .evaluate(
                "var get = Object.getOwnPropertyDescriptor(document, 'baseURI').get; \
                 get.call({});",
            )
            .expect_err("a borrowed receiver fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    // --- node tree traversal reads (leg 97, D105 — the D58 list's
    // childNodes/children/firstChild family plus the sibling/parent
    // complements: read-only tree structure over the hidden kids/parent
    // state) ---

    #[test]
    fn should_read_child_nodes_in_document_order_when_children_are_appended() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var a = document.createElement('span'); \
                     var t = document.createTextNode('x'); \
                     p.appendChild(a); p.appendChild(t); \
                     p.childNodes.length + ',' + (p.childNodes[0] === a) + ',' + \
                     (p.childNodes[1] === t)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("2,true,true".to_owned()),
            "childNodes is an identity-keeping snapshot in document order"
        );
    }

    #[test]
    fn should_read_children_filtering_out_text_nodes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var a = document.createElement('span'); \
                     var t = document.createTextNode('x'); \
                     var b = document.createElement('b'); \
                     p.appendChild(a); p.appendChild(t); p.appendChild(b); \
                     p.children.length + ',' + (p.children[0] === a) + ',' + \
                     (p.children[1] === b)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("2,true,true".to_owned()),
            "children keeps only the element children, in order"
        );
    }

    #[test]
    fn should_read_first_and_last_child_and_null_when_empty() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var empty_first = p.firstChild === null; \
                     var empty_last = p.lastChild === null; \
                     var a = document.createElement('span'); \
                     var b = document.createElement('b'); \
                     p.appendChild(a); p.appendChild(b); \
                     empty_first + ',' + empty_last + ',' + (p.firstChild === a) + \
                     ',' + (p.lastChild === b)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true".to_owned()),
            "firstChild/lastChild read the ends and null on an empty list"
        );
    }

    #[test]
    fn should_navigate_siblings_and_null_at_the_ends() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var a = document.createElement('span'); \
                     var t = document.createTextNode('x'); \
                     var b = document.createElement('b'); \
                     p.appendChild(a); p.appendChild(t); p.appendChild(b); \
                     (a.nextSibling === t) + ',' + (t.nextSibling === b) + ',' + \
                     (b.nextSibling === null) + ',' + (a.previousSibling === null) + \
                     ',' + (b.previousSibling === t)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true,true".to_owned()),
            "nextSibling/previousSibling walk the parent's kids and null at the ends"
        );
    }

    #[test]
    fn should_read_parent_element_only_for_element_parents() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var a = document.createElement('span'); \
                     p.appendChild(a); \
                     var detached = document.createElement('i'); \
                     (a.parentElement === p) + ',' + \
                     (document.body.parentElement === null) + ',' + \
                     (detached.parentElement === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true".to_owned()),
            "parentElement is the parent only when it is an element (the body's parent is the document; a detached node has none)"
        );
    }

    #[test]
    fn should_report_has_child_nodes_for_empty_and_non_empty_elements() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var empty = p.hasChildNodes(); \
                     p.appendChild(document.createElement('span')); \
                     empty + ',' + p.hasChildNodes()"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("false,true".to_owned()),
            "hasChildNodes reports the kids list's emptiness"
        );
    }

    #[test]
    fn should_expose_null_child_reads_and_false_has_child_nodes_on_text_nodes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var t = document.createTextNode('x'); \
                     var a = document.createElement('span'); \
                     p.appendChild(a); p.appendChild(t); \
                     (t.childNodes === null) + ',' + (t.children === null) + ',' + \
                     (t.firstChild === null) + ',' + (t.lastChild === null) + ',' + \
                     (t.hasChildNodes() === false) + ',' + (t.previousSibling === a) + \
                     ',' + (t.parentElement === p)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true,true,true,true".to_owned()),
            "a text node has no children (null reads, false hasChildNodes) but keeps its sibling/parent navigation"
        );
    }

    #[test]
    fn should_return_a_static_snapshot_that_does_not_mutate_the_tree() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var a = document.createElement('span'); \
                     p.appendChild(a); \
                     var snap = p.childNodes; \
                     snap.length = 0; \
                     snap.push(document.createElement('b')); \
                     var b = document.createElement('b'); \
                     p.appendChild(b); \
                     (p.childNodes.length === 2) + ',' + (p.childNodes[1] === b) + ',' + \
                     (snap.length === 1)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true".to_owned()),
            "the read is a snapshot — mutating it never touches the tree, and a later append is observed by a fresh read"
        );
    }

    #[test]
    fn should_fail_closed_on_a_tampered_children_list_entry() {
        let mut engine = JsEngine::new().expect("the engine builds");
        // The D56 tamper class: a non-object entry in the kids list fails
        // the traversal reads closed instead of serving a wrong node.
        let sources = [
            "var p = document.createElement('div'); \
             p.__rowser_script_dom.kids[0] = 42; \
             p.childNodes;",
            "var p = document.createElement('div'); \
             var a = document.createElement('span'); \
             p.appendChild(a); \
             p.__rowser_script_dom.kids[0] = 42; \
             p.firstChild;",
            "var p = document.createElement('div'); \
             var a = document.createElement('span'); \
             var t = document.createTextNode('x'); \
             p.appendChild(a); p.appendChild(t); \
             p.__rowser_script_dom.kids[1] = 'nope'; \
             p.children;",
        ];
        for source in sources {
            let error = engine
                .evaluate(source)
                .expect_err(&format!("{source} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_fail_closed_on_a_borrowed_traversal_receiver() {
        let mut engine = JsEngine::new().expect("the engine builds");
        // The accessor must exist first (a proper red — otherwise the
        // absent-descriptor `TypeError` rides, the D103/D104 noted class).
        assert_eq!(
            engine
                .evaluate(
                    "Object.getOwnPropertyDescriptor(document.body, 'childNodes') !== undefined"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the childNodes accessor is installed on elements"
        );
        let error = engine
            .evaluate(
                "var get = Object.getOwnPropertyDescriptor(document.body, 'childNodes').get; \
                 get.call({});",
            )
            .expect_err("a borrowed receiver fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }
}
