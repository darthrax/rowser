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
//!
//! Since D106 the element surface carries the mutation family —
//! `insertBefore`/`replaceChild`/`cloneNode`/`contains` atop the
//! `appendChild`/`removeChild` pair — over the same hidden `kids`/`parent`
//! state, with the D83 tick mirroring the mutations into the layout
//! document at the next tick (the D78/D102 mutation-visibility posture).
//!
//! Since D107 the document carries the tree root — the `html` element
//! over the pre-created `head` and `body` (document > html > (head, body),
//! the browser shape) — with the `documentElement`/`head`/`title`
//! accessors over the hidden state: the root scan fails closed on a
//! tampered root, a removed head reads `null`, and the title reads the
//! first `title` element in document order (the probe-measured browser
//! shapes).
//!
//! Since D109 the element surface carries the ChildNode/ParentNode family
//! — `remove`/`replaceWith`/`before`/`after`/`append`/`prepend` — over
//! the same hidden `kids`/`parent` state (the D106 mutation family's
//! recorded complement): string arguments build text nodes, nodes move
//! out of their old parents, and the cycle guard + the fail-closed
//! argument gates ride the D106 machinery (the probe-measured browser
//! shapes; the D83 tick mirrors the mutations at the next tick).
//!
//! Since D110 the node surface carries the text-value reads — the
//! `nodeValue`/`data` pair on text nodes (one writable value; the D83
//! tick mirrors a write at the next tick) + the `nodeValue` `null` read
//! on elements and the document — and the attribute-name surface:
//! `getAttributeNames` + the `attributes` NamedNodeMap v0 + the `Attr`
//! node v0 (its own module: [`crate::attributes`]).
//!
//! Since D111 the element surface carries the element-aware traversal
//! reads — `firstElementChild`/`lastElementChild`/`previousElementSibling`/
//! `nextElementSibling` (the D105 recorded list's remaining named item +
//! its family complement) over the same hidden `kids` state: the edge
//! reads scan from the edge toward the middle for the first element
//! child, the sibling reads step past the non-element siblings, and the
//! four reads are absent on text nodes (the probe-measured browser
//! shape — the realm keeps the D105 element-only attachment). Read-only
//! — no mutation rides them.
//!
//! Since D114 the text node carries the event trio —
//! `addEventListener`/`removeEventListener`/`dispatchEvent` (the D57/D61
//! recorded "text nodes are in the path but not event targets" item
//! closes): a text node is a full EventTarget riding the same shims as
//! every element, and the generic dispatch core treats it as a full
//! target (`this`/`target`/`currentTarget` = the text node; the
//! propagation path walks its ancestor chain; the at-target phase reads
//! 2). `click()` is **not** attached — Text is not an HTMLElement (the
//! probe-measured browser shape).
//!
//! Since D120 the attribute surface rides the HTML attribute-name rule
//! — the attribute-name comparison is ASCII case-insensitive: every
//! write (`setAttribute`, the NamedNodeMap's `setNamedItem` via its
//! construction-lowercased Attr names) stores the name ASCII-lowercased
//! and every lookup (`getAttribute`/`hasAttribute`/`removeAttribute`/
//! `getNamedItem`/`removeNamedItem`) lowercases the given name before
//! the state read (the probe-measured browser shape — `foÖO` keeps its
//! `Ö`: ASCII only). The parsed names ride the parser's lowercased
//! contract — one lowercase model across the hydration and script
//! surfaces.
//!
//! Since D121 the document surface carries the `createAttribute`
//! producer — it builds one detached `Attr` node (the D110/D120
//! recorded gap closes): the name rides the D120 attribute-name rule
//! (ASCII-lowercased at construction — the probe-measured browser
//! shape), the returned Attr carries no owner (`ownerElement`/
//! `parentNode` read null; the value rides its own snapshot), and
//! applying it rides `attributes.setNamedItem`, which attaches it to
//! the receiver (the probe-measured browser shape).

use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    native_function::NativeFunctionPointer,
    object::{FunctionObjectBuilder, ObjectInitializer, builtins::JsArray, builtins::JsFunction},
    property::Attribute,
};

use crate::attributes::{
    ATTRIBUTES_PROPERTY, attributes_get_shim, build_attributes_cache, get_attribute_names_shim,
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
    // `self` aliases the global object too — the browser's
    // `self === window === globalThis` identity (the D131 G2 gap:
    // testharness.js reads `self`).
    global
        .set(JsString::from("self"), global.clone(), true, context)
        .map(|_| ())
        .map_err(engine_error)?;
    // The top-level window-hierarchy globals (the D131 G3 gap: the
    // testharness `_forEach_windows` walks `w.parent` and reads
    // `window.opener`). A single top-level window is its own parent and
    // top, has no opener, and carries no frames — the shapes the harness
    // window walk reads on a frameless page. A distinct Window wrapper
    // (frame trees, cross-window identity) stays the recorded D58
    // companion; these are the top-level reads the harness needs.
    global
        .set(JsString::from("parent"), global.clone(), true, context)
        .map(|_| ())
        .map_err(engine_error)?;
    global
        .set(JsString::from("top"), global.clone(), true, context)
        .map(|_| ())
        .map_err(engine_error)?;
    global
        .set(JsString::from("opener"), JsValue::null(), true, context)
        .map(|_| ())
        .map_err(engine_error)?;
    let frames = JsArray::new(context).map_err(engine_error)?;
    global
        .set(
            JsString::from("frames"),
            JsObject::from(frames),
            true,
            context,
        )
        .map(|_| ())
        .map_err(engine_error)?;
    global
        .set(JsString::from("length"), 0u32, true, context)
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
    if !has_node_state(&object, context)? {
        return Err(type_error(format!("{who} requires an element")));
    }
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

/// The HTML attribute-name rule (the D58 recorded item, D120): the
/// attribute-name comparison is ASCII case-insensitive. Every attribute
/// write stores the name ASCII-lowercased and every attribute lookup
/// lowercases the given name before the state read (the probe-measured
/// browser shape — `setAttribute('fooBAR','1')` stores `foobar` and
/// `getAttribute('FOOBAR')` reads it; `foÖO` keeps its `Ö`: the
/// lowercasing is ASCII-only, no full-Unicode pass). The parsed names
/// ride the parser's lowercased contract — the same model. Non-ASCII
/// characters ride as given on both sides.
pub(crate) fn attribute_name_key(name: &str) -> JsString {
    JsString::from(name.to_ascii_lowercase())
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
    let insert_before = native_function(context, "insertBefore", insert_before_shim);
    let replace_child = native_function(context, "replaceChild", replace_child_shim);
    let clone_node = native_function(context, "cloneNode", clone_node_shim);
    let contains = native_function(context, "contains", contains_shim);
    let remove = native_function(context, "remove", remove_shim);
    let replace_with = native_function(context, "replaceWith", replace_with_shim);
    let before = native_function(context, "before", before_shim);
    let after = native_function(context, "after", after_shim);
    let append = native_function(context, "append", append_shim);
    let prepend = native_function(context, "prepend", prepend_shim);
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
    let get_elements_by_class_name = native_function(
        context,
        "getElementsByClassName",
        crate::query::get_elements_by_class_name_shim,
    );
    let get_elements_by_tag_name = native_function(
        context,
        "getElementsByTagName",
        crate::query::get_elements_by_tag_name_shim,
    );
    let matches = native_function(context, "matches", crate::query::matches_shim);
    let closest = native_function(context, "closest", crate::query::closest_shim);
    let class_list_get = native_function(context, "classList", class_list_get_shim);
    let style_get = native_function(context, "style", style_get_shim);
    let attributes_get = native_function(context, "attributes", attributes_get_shim);
    let get_attribute_names =
        native_function(context, "getAttributeNames", get_attribute_names_shim);
    let node_value_get = native_function(context, "nodeValue", node_value_get_shim);
    let child_nodes_get = native_function(context, "childNodes", child_nodes_get_shim);
    let children_get = native_function(context, "children", children_get_shim);
    let first_child_get = native_function(context, "firstChild", first_child_get_shim);
    let last_child_get = native_function(context, "lastChild", last_child_get_shim);
    let has_child_nodes = native_function(context, "hasChildNodes", has_child_nodes_shim);
    let next_sibling_get = native_function(context, "nextSibling", next_sibling_get_shim);
    let previous_sibling_get =
        native_function(context, "previousSibling", previous_sibling_get_shim);
    let first_element_child_get =
        native_function(context, "firstElementChild", first_element_child_get_shim);
    let last_element_child_get =
        native_function(context, "lastElementChild", last_element_child_get_shim);
    let previous_element_sibling_get = native_function(
        context,
        "previousElementSibling",
        previous_element_sibling_get_shim,
    );
    let next_element_sibling_get =
        native_function(context, "nextElementSibling", next_element_sibling_get_shim);
    let parent_element_get = native_function(context, "parentElement", parent_element_get_shim);

    // The media surface (D172): `<audio>`/`<video>` carry the
    // HTMLMediaElement surface — the handles are built before the
    // initializer borrows the context (the events.rs precedent).
    let media_surface = if crate::media::is_media_tag(&tag) {
        Some(crate::media::build_surface(context)?)
    } else {
        None
    };
    // The track surface (D187): `<track>` carries the HTMLTrackElement
    // surface — the same build-before-borrow precedent.
    let track_surface = if crate::track::is_track_tag(&tag) {
        Some(crate::track::build_track_surface(context)?)
    } else {
        None
    };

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
            JsString::from("insertBefore"),
            insert_before,
            Attribute::all(),
        )
        .property(
            JsString::from("replaceChild"),
            replace_child,
            Attribute::all(),
        )
        .property(JsString::from("cloneNode"), clone_node, Attribute::all())
        .property(JsString::from("contains"), contains, Attribute::all())
        .property(JsString::from("remove"), remove, Attribute::all())
        .property(
            JsString::from("replaceWith"),
            replace_with,
            Attribute::all(),
        )
        .property(JsString::from("before"), before, Attribute::all())
        .property(JsString::from("after"), after, Attribute::all())
        .property(JsString::from("append"), append, Attribute::all())
        .property(JsString::from("prepend"), prepend, Attribute::all())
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
        .property(
            JsString::from("getElementsByClassName"),
            get_elements_by_class_name,
            Attribute::all(),
        )
        .property(
            JsString::from("getElementsByTagName"),
            get_elements_by_tag_name,
            Attribute::all(),
        )
        .property(JsString::from("matches"), matches, Attribute::all())
        .property(JsString::from("closest"), closest, Attribute::all())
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
            JsString::from("attributes"),
            Some(attributes_get),
            None,
            Attribute::all(),
        )
        .property(
            JsString::from("getAttributeNames"),
            get_attribute_names,
            Attribute::all(),
        )
        .accessor(
            JsString::from("nodeValue"),
            Some(node_value_get),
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
            JsString::from("firstElementChild"),
            Some(first_element_child_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("lastElementChild"),
            Some(last_element_child_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("previousElementSibling"),
            Some(previous_element_sibling_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("nextElementSibling"),
            Some(next_element_sibling_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("parentElement"),
            Some(parent_element_get),
            None,
            Attribute::all(),
        );
    if let Some(surface) = media_surface {
        crate::media::attach_surface(&mut initializer, surface);
    }
    if let Some(surface) = track_surface {
        crate::track::attach_track_surface(&mut initializer, surface);
    }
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
    let attributes_map = build_attributes_cache(context, element.clone())?;
    element.set(
        JsString::from(ATTRIBUTES_PROPERTY),
        attributes_map,
        true,
        context,
    )?;
    // The media state (D172): the hidden state initializes at build so
    // the hydration seed and every surface call find it ready.
    if crate::media::is_media_tag(&tag) {
        crate::media::init_state(&element, &tag, context)?;
    }
    // The track state (D187): the hidden state initializes at build so
    // the hydration seed and every surface call find it ready.
    if crate::track::is_track_tag(&tag) {
        crate::track::init_track_state(&element, context)?;
    }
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
    let node_value_get = native_function(context, "nodeValue", node_value_get_shim);
    let node_value_set = native_function(context, "nodeValue", node_value_set_shim);
    let data_get = native_function(context, "data", node_value_get_shim);
    let data_set = native_function(context, "data", node_value_set_shim);
    // The event trio rides the same shims as every element (the D58/D61
    // event model — a text node is a full EventTarget, the D114 closure of
    // the D57/D61 "text nodes are not event targets" item).
    let add_event_listener =
        native_function(context, "addEventListener", events::add_event_listener_shim);
    let remove_event_listener = native_function(
        context,
        "removeEventListener",
        events::remove_event_listener_shim,
    );
    let dispatch_event = native_function(context, "dispatchEvent", events::dispatch_event_shim);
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
            JsString::from("nodeValue"),
            Some(node_value_get),
            Some(node_value_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("data"),
            Some(data_get),
            Some(data_set),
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
        );
    let node = initializer.build();
    node.set(JsString::from(DOM_STATE_PROPERTY), state, true, context)?;
    Ok(node)
}

/// Builds the `document` object: the tree root (the `html` element over
/// the pre-created `head` and `body` — the D107 browser shape: document >
/// html > (head, body)), the factory/query methods, the `cookie` accessor,
/// the `URL`/`baseURI` accessors (the D94/D95 companions — the current
/// document url / the api base url), the D107 tree-root accessors
/// (`documentElement`/`head`/`title`), and the root→document parent link.
fn build_document(context: &mut Context) -> JsResult<JsObject> {
    let html = build_element(context, "html".to_owned())?;
    let head = build_element(context, "head".to_owned())?;
    let body = build_element(context, "BODY".to_owned())?;
    let root_kids = JsArray::new(context)?;
    root_kids.push(html.clone(), context)?;
    let state = ObjectInitializer::new(context)
        .property(
            JsString::from("kind"),
            JsString::from(KIND_DOCUMENT),
            Attribute::all(),
        )
        .property(JsString::from("parent"), JsValue::null(), Attribute::all())
        .property(
            JsString::from("kids"),
            JsObject::from(root_kids),
            Attribute::all(),
        )
        .build();
    let create_element = native_function(context, "createElement", create_element_shim);
    let create_element_ns = native_function(context, "createElementNS", create_element_ns_shim);
    let create_text_node = native_function(context, "createTextNode", create_text_node_shim);
    let create_attribute = native_function(context, "createAttribute", create_attribute_shim);
    let get_element_by_id = native_function(context, "getElementById", get_element_by_id_shim);
    let query_selector =
        native_function(context, "querySelector", crate::query::query_selector_shim);
    let query_selector_all = native_function(
        context,
        "querySelectorAll",
        crate::query::query_selector_all_shim,
    );
    let get_elements_by_class_name = native_function(
        context,
        "getElementsByClassName",
        crate::query::get_elements_by_class_name_shim,
    );
    let get_elements_by_tag_name = native_function(
        context,
        "getElementsByTagName",
        crate::query::get_elements_by_tag_name_shim,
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
    let document_element_get =
        native_function(context, "documentElement", document_element_get_shim);
    let head_get = native_function(context, "head", document_head_get_shim);
    let title_get = native_function(context, "title", document_title_get_shim);
    let title_set = native_function(context, "title", document_title_set_shim);
    let ready_state_get = native_function(context, "readyState", ready_state_get_shim);
    let node_value_get = native_function(context, "nodeValue", node_value_get_shim);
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
            JsString::from("createElementNS"),
            create_element_ns,
            Attribute::all(),
        )
        .property(
            JsString::from("createTextNode"),
            create_text_node,
            Attribute::all(),
        )
        .property(
            JsString::from("createAttribute"),
            create_attribute,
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
            JsString::from("getElementsByClassName"),
            get_elements_by_class_name,
            Attribute::all(),
        )
        .property(
            JsString::from("getElementsByTagName"),
            get_elements_by_tag_name,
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
        )
        .accessor(
            JsString::from("documentElement"),
            Some(document_element_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("head"),
            Some(head_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("title"),
            Some(title_get),
            Some(title_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("readyState"),
            Some(ready_state_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("nodeValue"),
            Some(node_value_get),
            None,
            Attribute::all(),
        );
    let document = initializer.build();
    document.set(JsString::from(DOM_STATE_PROPERTY), state, true, context)?;
    // The tree-root links: html over the document, head and body over the
    // root (the D107 browser shape — the body's parent moves from the
    // document to the root element).
    let html_state = node_state(&html, context)?;
    let html_kids = state_kids(&html_state, context)?;
    html_kids.push(head.clone(), context)?;
    html_kids.push(body.clone(), context)?;
    html_state.set(
        JsString::from("parent"),
        JsValue::from(document.clone()),
        true,
        context,
    )?;
    let head_state = node_state(&head, context)?;
    head_state.set(
        JsString::from("parent"),
        JsValue::from(html.clone()),
        true,
        context,
    )?;
    let body_state = node_state(&body, context)?;
    body_state.set(JsString::from("parent"), JsValue::from(html), true, context)?;
    Ok(document)
}

/// The document's root element (the `html` element) — the tree-root scan
/// the `documentElement`/`head` accessors and the hydration head mirror
/// share. Fail-closed (the D56 class): a non-object kids entry, a
/// non-html element entry, or an exhausted list — the realm always
/// installs the html root, so its absence is tampering, not a legitimate
/// null (the recorded v0 posture; the browser's first-element-child
/// shape diverges on a tampered root).
pub(crate) fn document_root_element(
    document: &JsObject,
    context: &mut Context,
) -> JsResult<JsObject> {
    let state = node_state(document, context)?;
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
    for position in 0..length {
        // JS array lengths cap at 2^32-1, so the index always fits an i64.
        let value = kids.at(position as i64, context)?;
        let child = value
            .as_object()
            .ok_or_else(|| type_error("the DOM children list is malformed"))?;
        let child_state = node_state(&child, context)?;
        if state_kind(&child_state, context)? == KIND_TEXT {
            continue;
        }
        if state_tag(&child_state, context)? == "HTML" {
            return Ok(child);
        }
        return Err(type_error("the document root is malformed"));
    }
    Err(type_error("the document carries no root element"))
}

/// The document's head element: the first `head` element in the root
/// element's kids (scan semantics — text entries and non-head elements
/// skip). `None` when absent — a legitimate removal (the probe-measured
/// browser shape: a removed head reads null). A non-object kids entry
/// fails closed (the D56 tamper class).
pub(crate) fn document_head_element(
    document: &JsObject,
    context: &mut Context,
) -> JsResult<Option<JsObject>> {
    let root = document_root_element(document, context)?;
    let state = node_state(&root, context)?;
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
    for position in 0..length {
        // JS array lengths cap at 2^32-1, so the index always fits an i64.
        let value = kids.at(position as i64, context)?;
        let child = value
            .as_object()
            .ok_or_else(|| type_error("the DOM children list is malformed"))?;
        let child_state = node_state(&child, context)?;
        if state_kind(&child_state, context)? != KIND_ELEMENT {
            continue;
        }
        if state_tag(&child_state, context)? == "HEAD" {
            return Ok(Some(child));
        }
    }
    Ok(None)
}

/// The first `title` element in the document (pre-order document order —
/// the probe-measured browser shape: the title search spans the whole
/// document, not just the head). The iterative stack walk (the
/// `collect_text` shape) under the shared step cap; a non-object kids
/// entry fails closed (the D56 class — `push_children_in_reverse` gates).
fn find_title_element(document: &JsObject, context: &mut Context) -> JsResult<Option<JsObject>> {
    let state = node_state(document, context)?;
    let kids = state_kids(&state, context)?;
    let mut stack = Vec::new();
    push_children_in_reverse(&kids, &mut stack, context)?;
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
        if state_tag(&state, context)? == "TITLE" {
            return Ok(Some(node));
        }
        let kids = state_kids(&state, context)?;
        push_children_in_reverse(&kids, &mut stack, context)?;
    }
    Ok(None)
}

/// Replaces an element's children with a single text node (the
/// `textContent` setter's element branch and the `document.title` setter
/// share the shape). An empty text leaves the element childless.
fn set_element_text(element: &JsObject, text: String, context: &mut Context) -> JsResult<()> {
    let state = node_state(element, context)?;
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
            JsValue::from(element.clone()),
            true,
            context,
        )?;
        let kids = state_kids(&state, context)?;
        kids.push(text_node, context)?;
    }
    Ok(())
}

/// The `document.documentElement` getter: the tree root (the `html`
/// element — the D107 family). Getter-only (the HTML spec's readonly
/// shape — the D93/D102/D103/D104 accessor semantics). The read fails
/// closed on a tampered root (the D56 class — the realm always installs
/// the root; absence is tampering, not a legitimate null).
fn document_element_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let document = crate::cookie::require_document(this, context, "documentElement")?;
    let root = document_root_element(&document, context)?;
    Ok(JsValue::from(root))
}

/// The `document.head` getter: the first `head` element in the root's
/// kids, `null` when absent (the probe-measured browser shape — a
/// removed head reads null). Getter-only (the accessor semantics above).
/// The root scan fails closed on a tampered root (the D56 class).
fn document_head_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let document = crate::cookie::require_document(this, context, "head")?;
    Ok(match document_head_element(&document, context)? {
        Some(head) => JsValue::from(head),
        None => JsValue::null(),
    })
}

/// The `document.title` getter: the text of the first `title` element in
/// the document (the probe-measured browser shape — document order, the
/// whole document), the empty string when none exists. The walk fails
/// closed on a tampered entry (the D56 class).
fn document_title_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let document = crate::cookie::require_document(this, context, "title")?;
    let mut text = String::new();
    if let Some(title) = find_title_element(&document, context)? {
        let state = node_state(&title, context)?;
        let kids = state_kids(&state, context)?;
        collect_text(&kids, &mut text, context)?;
    }
    Ok(JsValue::from(JsString::from(text)))
}

/// The `document.title` setter: the found title element's children are
/// replaced with one text node; without a title element a new one is
/// appended at the head's end (the probe-measured browser shape); without
/// a head the setter is inert (no throw — the probe-measured shape). A
/// non-string value fails closed (the D58/D90 posture — the browser's
/// ToString coercion is a recorded refinement).
fn document_title_set_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let document = crate::cookie::require_document(this, context, "title")?;
    let value = args.get_or_undefined(0);
    if !value.is_string() {
        return Err(type_error("the title setter expects a string"));
    }
    let text = value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default();
    if let Some(title) = find_title_element(&document, context)? {
        set_element_text(&title, text, context)?;
        return Ok(JsValue::undefined());
    }
    if let Some(head) = document_head_element(&document, context)? {
        let title = build_element(context, "title".to_owned())?;
        let head_state = node_state(&head, context)?;
        let kids = state_kids(&head_state, context)?;
        kids.push(title.clone(), context)?;
        let title_state = node_state(&title, context)?;
        title_state.set(JsString::from("parent"), JsValue::from(head), true, context)?;
        set_element_text(&title, text, context)?;
    }
    Ok(JsValue::undefined())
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
    let Some(found) = kids_position(parent, child, context)? else {
        return Ok(false);
    };
    let state = node_state(parent, context)?;
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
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

/// The index of `child` in `parent`'s children list, or `None` when
/// absent. Every kids entry must be a node object — a non-object entry
/// fails closed (the D56 tamper class).
fn kids_position(
    parent: &JsObject,
    child: &JsObject,
    context: &mut Context,
) -> JsResult<Option<u64>> {
    let state = node_state(parent, context)?;
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
    for position in 0..length {
        // JS array lengths cap at 2^32-1, so the index always fits an i64.
        let value = kids.at(position as i64, context)?;
        let object = value
            .as_object()
            .ok_or_else(|| type_error("the DOM children list is malformed"))?;
        if object == *child {
            return Ok(Some(position));
        }
    }
    Ok(None)
}

/// Rebuilds `parent`'s children list with `node` inserted at `position`
/// (the list rebuild — the `detach` shape; arrays have no in-place insert
/// in the safe API). `position` may equal the list length (the append
/// slot).
fn kids_with_inserted(
    parent: &JsObject,
    position: u64,
    node: &JsObject,
    context: &mut Context,
) -> JsResult<()> {
    let state = node_state(parent, context)?;
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
    let mut rebuilt = Vec::new();
    for slot in 0..=length {
        if slot == position {
            rebuilt.push(JsValue::from(node.clone()));
        }
        if slot < length {
            rebuilt.push(kids.at(slot as i64, context)?);
        }
    }
    let replacement = JsArray::new(context)?;
    for value in rebuilt {
        replacement.push(value, context)?;
    }
    state.set(
        JsString::from("kids"),
        JsObject::from(replacement),
        true,
        context,
    )?;
    Ok(())
}

/// Whether `target` appears in the pre-order walk over `kids`' subtree
/// (the iterative walk — the `collect_text` shape; the step cap rides — a
/// tampered tree fails closed instead of hanging).
fn kids_tree_contains(kids: &JsArray, target: &JsObject, context: &mut Context) -> JsResult<bool> {
    let mut stack = Vec::new();
    push_children_in_reverse(kids, &mut stack, context)?;
    let mut steps = 0u64;
    while let Some(node) = stack.pop() {
        steps += 1;
        if steps > MAX_WALK_STEPS {
            return Err(type_error("the DOM tree walk hit its step cap"));
        }
        if node == *target {
            return Ok(true);
        }
        let state = node_state(&node, context)?;
        if state_kind(&state, context)? == KIND_ELEMENT {
            let child_kids = state_kids(&state, context)?;
            push_children_in_reverse(&child_kids, &mut stack, context)?;
        }
    }
    Ok(false)
}

/// The cycle guard (the `appendChild` walk shape): `node` must not be
/// `parent` itself or one of its ancestors — a tampered or cyclic tree
/// fails closed instead of building a cycle (the `MAX_WALK_STEPS` cap
/// rides the walk).
fn reject_ancestor_cycle(
    parent: &JsObject,
    node: &JsObject,
    who: &str,
    context: &mut Context,
) -> JsResult<()> {
    if node == parent {
        return Err(type_error(format!("{who} cannot move a node into itself")));
    }
    let mut current = Some(parent.clone());
    let mut steps = 0u64;
    while let Some(current_node) = current {
        steps += 1;
        if steps > MAX_WALK_STEPS {
            return Err(type_error("the DOM parent chain is malformed"));
        }
        if current_node == *node {
            return Err(type_error(format!(
                "{who} cannot move a node into its own ancestor chain"
            )));
        }
        let state = node_state(&current_node, context)?;
        current = state_parent(&state, context)?;
    }
    Ok(())
}

/// Coerces the variadic arguments of the ChildNode/ParentNode family:
/// every argument must be a node (an element or a text node) or a string
/// (which builds a text node — the browser shape; an empty string builds
/// an empty text node, the probe-measured shape). Anything else fails
/// closed with one uniform message (the D90 string-gate shape — the
/// browser's ToString coercion of non-node arguments is the recorded
/// divergence).
fn coerce_child_nodes(
    args: &[JsValue],
    who: &str,
    context: &mut Context,
) -> JsResult<Vec<JsObject>> {
    let mut nodes = Vec::new();
    for value in args {
        if let Some(text) = value.as_string() {
            nodes.push(build_text_node(context, text.to_std_string_lossy())?);
        } else {
            let object = value
                .as_object()
                .ok_or_else(|| type_error(format!("{who} expects a node or a string")))?;
            let state = node_state(&object, context)?;
            match state_kind(&state, context)? {
                KIND_ELEMENT | KIND_TEXT => nodes.push(object),
                _ => {
                    return Err(type_error(format!("{who} expects a node or a string")));
                }
            }
        }
    }
    Ok(nodes)
}

/// Rebuilds `parent`'s children list with `nodes` inserted in order at
/// `slot`, `slot + 1`, … (the [`kids_with_inserted`] list-rebuild shape
/// run over a run — each insertion shifts the later slots).
fn kids_with_run_inserted(
    parent: &JsObject,
    slot: u64,
    nodes: &[JsObject],
    context: &mut Context,
) -> JsResult<()> {
    for (offset, node) in nodes.iter().enumerate() {
        kids_with_inserted(parent, slot + offset as u64, node, context)?;
    }
    Ok(())
}

/// Builds one clone of a single node (the shallow half): an element clone
/// rebuilds via [`build_element`] (the single element-construction site —
/// the D102 posture) with the attribute table copied entry-by-entry (the
/// realm key order — the D83 posture; non-string keys cannot arise from
/// the gated setters and are skipped); a text clone rebuilds the text.
/// A tampered non-string attribute value fails closed (the D56 class).
fn clone_single_node(node: &JsObject, context: &mut Context) -> JsResult<JsObject> {
    let state = node_state(node, context)?;
    match state_kind(&state, context)? {
        KIND_ELEMENT => {
            let tag = state_tag(&state, context)?;
            let clone = build_element(context, tag)?;
            let attrs = state_attrs(&state, context)?;
            let clone_state = node_state(&clone, context)?;
            let clone_attrs = state_attrs(&clone_state, context)?;
            for key in attrs.own_property_keys(context)? {
                let name = match key {
                    boa_engine::property::PropertyKey::String(text) => text,
                    _ => continue,
                };
                let value = attrs.get(name.clone(), context)?;
                if !value.is_string() {
                    return Err(type_error("the attribute value is malformed"));
                }
                let text = value
                    .as_string()
                    .map(|text| text.to_std_string_lossy())
                    .unwrap_or_default();
                clone_attrs.set(name, JsValue::from(JsString::from(text)), true, context)?;
            }
            Ok(clone)
        }
        KIND_TEXT => {
            let text = state_text(&state, context)?;
            build_text_node(context, text)
        }
        _ => Err(type_error("cloneNode expects an element or a text node")),
    }
}

/// Builds the clone of `root`'s subtree: a shallow clone rebuilds the node
/// alone; a deep clone rebuilds every descendant iteratively (the step cap
/// rides — a tampered deep tree fails closed instead of overflowing the
/// Rust stack). Parent links are rebuilt on the clones; the clones carry
/// distinct identity (the D56 hidden-state discipline — a cloned element
/// carries fresh `classList`/`style` caches, the D78/D102 identity
/// posture; event listeners are not cloned — the D57 per-target store).
fn clone_subtree(root: &JsObject, deep: bool, context: &mut Context) -> JsResult<JsObject> {
    let clone = clone_single_node(root, context)?;
    if !deep {
        return Ok(clone);
    }
    let mut stack: Vec<(JsObject, JsObject)> = vec![(root.clone(), clone.clone())];
    let mut steps = 0u64;
    while let Some((original, clone_node)) = stack.pop() {
        steps += 1;
        if steps > MAX_WALK_STEPS {
            return Err(type_error("the DOM tree walk hit its step cap"));
        }
        let state = node_state(&original, context)?;
        if state_kind(&state, context)? != KIND_ELEMENT {
            continue;
        }
        let kids = state_kids(&state, context)?;
        let length = kids.length(context)?;
        let clone_state = node_state(&clone_node, context)?;
        let clone_kids = state_kids(&clone_state, context)?;
        for position in 0..length {
            // JS array lengths cap at 2^32-1, so the index always fits an i64.
            let value = kids.at(position as i64, context)?;
            let child = value
                .as_object()
                .ok_or_else(|| type_error("the DOM children list is malformed"))?;
            let child_clone = clone_single_node(&child, context)?;
            let child_clone_state = node_state(&child_clone, context)?;
            child_clone_state.set(
                JsString::from("parent"),
                JsValue::from(clone_node.clone()),
                true,
                context,
            )?;
            clone_kids.push(child_clone.clone(), context)?;
            stack.push((child, child_clone));
        }
    }
    Ok(clone)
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
    sibling_at_step(this, offset, false, who, context)
}

/// Sibling navigation with an element filter: the node's adjacent
/// sibling in the parent's kids list (`offset` +1 = next, −1 =
/// previous), or `null` at the ends, when the node is detached, or
/// when the parent carries no kids list (the `document`). When
/// `element_only`, the walk keeps stepping in the `offset` direction
/// past the non-element entries until it finds an element or runs off
/// the end (the D111 element-aware sibling reads — the probe-measured
/// browser shape skips the non-element siblings). A node whose parent
/// link is set but that is absent from the parent's kids list is a
/// malformed tree — fail closed (the D56 class); a non-object kids
/// entry fails closed likewise.
fn sibling_at_step(
    this: &JsValue,
    offset: i64,
    element_only: bool,
    who: &str,
    context: &mut Context,
) -> JsResult<JsValue> {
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
    let mut target = found as i64 + offset;
    while target >= 0 && target < length as i64 {
        let value = kids.at(target, context)?;
        let object = value
            .as_object()
            .ok_or_else(|| type_error("the DOM children list is malformed"))?;
        if !element_only {
            return Ok(JsValue::from(object));
        }
        let child_state = node_state(&object, context)?;
        if state_kind(&child_state, context)? == KIND_ELEMENT {
            return Ok(JsValue::from(object));
        }
        target += offset;
    }
    Ok(JsValue::null())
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

/// The `document.createElementNS(namespace, qualifiedName)` method (the
/// D131 G4 gap — testharness.js builds its output nodes with it). The
/// namespace must be a string and the qualified name a non-empty string
/// (the `createElement` gate shape); the element is built from the
/// qualified name's **local part** — the segment after the last `:` (the
/// whole name when unqualified). The v0 surface accepts and ignores the
/// namespace: the realm keeps no namespace state, and the output pipeline
/// (textContent/appendChild) renders the node regardless (the namespace
/// modeling — `namespaceURI`/`localName` reads — is a recorded
/// refinement).
fn create_element_ns_shim(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let _namespace = require_string(args.get_or_undefined(0), "createElementNS")?;
    let qualified = require_string(args.get_or_undefined(1), "createElementNS")?;
    if qualified.is_empty() {
        return Err(type_error(
            "createElementNS expects a non-empty qualified name",
        ));
    }
    let local = qualified.rsplit(':').next().unwrap_or(qualified.as_str());
    Ok(JsValue::from(build_element(context, local.to_owned())?))
}

/// The `document.readyState` getter (the D131 G6 gap — testharness.js
/// reads it to decide whether the output pass waits for the load event).
/// The realm hydrates the whole document before the page-load script
/// pass, so the document reports `complete` — there is no
/// loading/interactive transition and no load event in the realm (the
/// load event itself is the D131 G7 gap, a recorded refinement). The
/// accessor is getter-only (the D93 accessor semantics: a sloppy-mode
/// assignment is ignored, a strict-mode one a `TypeError`).
fn ready_state_get_shim(
    _this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    Ok(JsValue::from(JsString::from("complete")))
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

/// The `document.createAttribute(name)` method: builds one detached
/// `Attr` node (the D110/D120 recorded gap — the D121 slice). The name
/// must be a non-empty string (fail-closed — the `createElement` gate
/// shape; the browser's `InvalidCharacterError` taxonomy is a recorded
/// refinement) and rides the D120 attribute-name rule (ASCII-lowercased
/// at construction — the probe-measured browser shape). The returned
/// Attr is detached (`ownerElement`/`parentNode` read null; the value
/// rides its own snapshot); applying it rides `attributes.setNamedItem`
/// (the D110 map surface), which attaches it to the receiver (the
/// probe-measured browser shape).
fn create_attribute_shim(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let name = require_string(args.get_or_undefined(0), "createAttribute")?;
    if name.is_empty() {
        return Err(type_error("createAttribute expects a non-empty name"));
    }
    let key = attribute_name_key(&name);
    Ok(JsValue::from(crate::attributes::build_detached_attr_node(
        context,
        key,
        String::new(),
    )?))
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

/// The `element.insertBefore(newNode, referenceNode)` method: links
/// `newNode` before `referenceNode` and returns it. A null or undefined
/// reference appends at the end (the browser shape — the probe-measured
/// shape). The new node is detached from its old parent first (the move);
/// it cannot be the element itself or one of its ancestors (the cycle
/// guard — v0 fails closed instead of building a cycle). `referenceNode`
/// must be a current child (fail closed otherwise — the browser's
/// NotFoundError rides a plain `TypeError` in v0, the D76 taxonomy
/// posture). A reference equal to the new node is a no-op returning the
/// node (the probe-measured conservative shape).
fn insert_before_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let parent = require_element(this, context, "insertBefore")?;
    let new_node = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| type_error("insertBefore expects an element or a text node"))?;
    require_node(&new_node, context, "insertBefore")?;
    let reference = args.get_or_undefined(1);
    if reference.is_null() || reference.is_undefined() {
        reject_ancestor_cycle(&parent, &new_node, "insertBefore", context)?;
        if let Some(old_parent) = state_parent(&node_state(&new_node, context)?, context)? {
            detach(&old_parent, &new_node, context)?;
        }
        let parent_state = node_state(&parent, context)?;
        let kids = state_kids(&parent_state, context)?;
        kids.push(new_node.clone(), context)?;
        let new_node_state = node_state(&new_node, context)?;
        new_node_state.set(
            JsString::from("parent"),
            JsValue::from(parent),
            true,
            context,
        )?;
        return Ok(JsValue::from(new_node));
    }
    let reference_node = reference
        .as_object()
        .ok_or_else(|| type_error("insertBefore expects a node reference, null, or undefined"))?;
    require_node(&reference_node, context, "insertBefore")?;
    if reference_node == new_node {
        return Ok(JsValue::from(new_node));
    }
    reject_ancestor_cycle(&parent, &new_node, "insertBefore", context)?;
    if let Some(old_parent) = state_parent(&node_state(&new_node, context)?, context)? {
        detach(&old_parent, &new_node, context)?;
    }
    let Some(position) = kids_position(&parent, &reference_node, context)? else {
        return Err(type_error(
            "insertBefore expects a reference that is one of the element's children",
        ));
    };
    kids_with_inserted(&parent, position, &new_node, context)?;
    let new_node_state = node_state(&new_node, context)?;
    new_node_state.set(
        JsString::from("parent"),
        JsValue::from(parent),
        true,
        context,
    )?;
    Ok(JsValue::from(new_node))
}

/// The `element.replaceChild(newChild, oldChild)` method: replaces
/// `oldChild` with `newChild` in place and returns `oldChild`. `newChild`
/// is detached from its old parent first (the move — a new child inside
/// the old child's subtree moves out, the probe-measured shape). A new
/// child equal to the old child is a no-op returning the old child (the
/// probe-measured shape). `oldChild` must be a current child (fail closed
/// otherwise — the browser's NotFoundError rides a plain `TypeError` in
/// v0). The new child cannot be the element itself or one of its
/// ancestors (the cycle guard — v0 fails closed).
fn replace_child_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let parent = require_element(this, context, "replaceChild")?;
    let new_child = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| type_error("replaceChild expects an element or a text node"))?;
    require_node(&new_child, context, "replaceChild")?;
    let old_child = args
        .get_or_undefined(1)
        .as_object()
        .ok_or_else(|| type_error("replaceChild expects an element or a text node"))?;
    require_node(&old_child, context, "replaceChild")?;
    if new_child == old_child {
        return Ok(JsValue::from(old_child));
    }
    reject_ancestor_cycle(&parent, &new_child, "replaceChild", context)?;
    if kids_position(&parent, &old_child, context)?.is_none() {
        return Err(type_error(
            "replaceChild expects one of the element's children",
        ));
    }
    if let Some(old_parent) = state_parent(&node_state(&new_child, context)?, context)? {
        detach(&old_parent, &new_child, context)?;
    }
    let Some(position) = kids_position(&parent, &old_child, context)? else {
        return Err(type_error(
            "replaceChild expects one of the element's children",
        ));
    };
    detach(&parent, &old_child, context)?;
    kids_with_inserted(&parent, position, &new_child, context)?;
    let new_child_state = node_state(&new_child, context)?;
    new_child_state.set(
        JsString::from("parent"),
        JsValue::from(parent),
        true,
        context,
    )?;
    let old_child_state = node_state(&old_child, context)?;
    old_child_state.set(JsString::from("parent"), JsValue::null(), true, context)?;
    Ok(JsValue::from(old_child))
}

/// The `element.cloneNode(deep)` method: rebuilds the element (the
/// attribute table copied; the kids list empty for a shallow clone) or,
/// for a deep clone, the whole subtree with distinct identity. The deep
/// flag is boolean-only in v0 (absent/null read shallow — the browser's
/// ToBoolean coercion is a recorded refinement); a non-boolean fails
/// closed. The clone is detached (the browser shape).
fn clone_node_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let element = require_element(this, context, "cloneNode")?;
    let deep_value = args.get_or_undefined(0);
    let deep = if deep_value.is_undefined() || deep_value.is_null() {
        false
    } else if deep_value.is_boolean() {
        deep_value.as_boolean().unwrap_or(false)
    } else {
        return Err(type_error("cloneNode expects a boolean deep flag"));
    };
    Ok(JsValue::from(clone_subtree(&element, deep, context)?))
}

/// The `element.contains(other)` method: whether `other` is the element
/// itself or one of its descendants (the inclusive shape). Null and
/// undefined read `false` (the browser's nullable shape — the
/// probe-measured shape); a non-node argument fails closed with a
/// `TypeError` (the browser's shape — the probe-measured shape). A
/// tampered kids entry fails closed through the walk (the D56 class).
fn contains_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let element = require_element(this, context, "contains")?;
    let other = args.get_or_undefined(0);
    if other.is_null() || other.is_undefined() {
        return Ok(JsValue::from(false));
    }
    let other_object = other
        .as_object()
        .ok_or_else(|| type_error("contains expects a node"))?;
    let other_state = node_state(&other_object, context)?;
    if state_kind(&other_state, context)? == KIND_DOCUMENT {
        return Ok(JsValue::from(false));
    }
    if other_object == element {
        return Ok(JsValue::from(true));
    }
    let state = node_state(&element, context)?;
    let kids = state_kids(&state, context)?;
    Ok(JsValue::from(kids_tree_contains(
        &kids,
        &other_object,
        context,
    )?))
}

/// The `element.remove()` method (the ChildNode family — the D106
/// recorded list's first item): detaches the element from its parent and
/// reads `undefined`. A detached element's remove is a no-op (the
/// probe-measured browser shape). Element-only (the D106 posture — the
/// text-node ChildNode surface is a recorded refinement).
fn remove_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let element = require_element(this, context, "remove")?;
    if let Some(parent) = state_parent(&node_state(&element, context)?, context)? {
        detach(&parent, &element, context)?;
        let state = node_state(&element, context)?;
        state.set(JsString::from("parent"), JsValue::null(), true, context)?;
    }
    Ok(JsValue::undefined())
}

/// The `element.replaceWith(...nodes)` method (the ChildNode family): the
/// element is replaced in place by the nodes (strings build text nodes —
/// in argument order) and reads `undefined`. Zero arguments remove the
/// element; every-arguments-are-the-element-itself is a conservative
/// no-op (the probe-measured shapes). A parentless element is a no-op
/// (the new nodes stay detached — the probe-measured shape). Each node
/// moves out of its old parent; a node that is the element itself or an
/// ancestor of the element's parent fails closed (the cycle guard — the
/// browser's HierarchyRequestError rides a plain `TypeError`, the D76
/// posture).
fn replace_with_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let element = require_element(this, context, "replaceWith")?;
    let nodes = coerce_child_nodes(args, "replaceWith", context)?;
    let Some(parent) = state_parent(&node_state(&element, context)?, context)? else {
        return Ok(JsValue::undefined());
    };
    if nodes.is_empty() {
        detach(&parent, &element, context)?;
        let state = node_state(&element, context)?;
        state.set(JsString::from("parent"), JsValue::null(), true, context)?;
        return Ok(JsValue::undefined());
    }
    let inserted: Vec<JsObject> = nodes
        .iter()
        .filter(|node| **node != element)
        .cloned()
        .collect();
    if inserted.is_empty() {
        return Ok(JsValue::undefined());
    }
    for node in &inserted {
        reject_ancestor_cycle(&parent, node, "replaceWith", context)?;
    }
    for node in &inserted {
        if let Some(old_parent) = state_parent(&node_state(node, context)?, context)? {
            detach(&old_parent, node, context)?;
        }
    }
    let Some(position) = kids_position(&parent, &element, context)? else {
        return Err(type_error(
            "replaceWith expects the element to be a child of its parent",
        ));
    };
    detach(&parent, &element, context)?;
    let element_state = node_state(&element, context)?;
    element_state.set(JsString::from("parent"), JsValue::null(), true, context)?;
    kids_with_run_inserted(&parent, position, &inserted, context)?;
    for node in &inserted {
        let node_state = node_state(node, context)?;
        node_state.set(
            JsString::from("parent"),
            JsValue::from(parent.clone()),
            true,
            context,
        )?;
    }
    Ok(JsValue::undefined())
}

/// The shared `before`/`after` body (the ChildNode family): the nodes
/// (strings build text nodes — in argument order) are inserted before or
/// after the element within its parent and the call reads `undefined`.
/// Zero arguments and every-arguments-are-the-element-itself are no-ops;
/// a parentless element is a no-op (the probe-measured shapes). A
/// document parent fails closed (the probe-measured root-level
/// HierarchyRequestError shape — `after` at the root rides the same
/// gate, unprobed). Each node moves out of its old parent; a node that
/// is the element itself or an ancestor of the element's parent fails
/// closed (the cycle guard).
fn insert_around_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
    after: bool,
) -> JsResult<JsValue> {
    let who = if after { "after" } else { "before" };
    let element = require_element(this, context, who)?;
    let nodes = coerce_child_nodes(args, who, context)?;
    let Some(parent) = state_parent(&node_state(&element, context)?, context)? else {
        return Ok(JsValue::undefined());
    };
    if state_kind(&node_state(&parent, context)?, context)? == KIND_DOCUMENT {
        return Err(type_error(format!(
            "{who} cannot run against the document root"
        )));
    }
    let inserted: Vec<JsObject> = nodes
        .iter()
        .filter(|node| **node != element)
        .cloned()
        .collect();
    if inserted.is_empty() {
        return Ok(JsValue::undefined());
    }
    for node in &inserted {
        reject_ancestor_cycle(&parent, node, who, context)?;
    }
    for node in &inserted {
        if let Some(old_parent) = state_parent(&node_state(node, context)?, context)? {
            detach(&old_parent, node, context)?;
        }
    }
    let Some(position) = kids_position(&parent, &element, context)? else {
        return Err(type_error(format!(
            "{who} expects the element to be a child of its parent"
        )));
    };
    let slot = if after { position + 1 } else { position };
    kids_with_run_inserted(&parent, slot, &inserted, context)?;
    for node in &inserted {
        let node_state = node_state(node, context)?;
        node_state.set(
            JsString::from("parent"),
            JsValue::from(parent.clone()),
            true,
            context,
        )?;
    }
    Ok(JsValue::undefined())
}

/// The `element.before(...nodes)` method (the ChildNode family).
fn before_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    insert_around_shim(this, args, context, false)
}

/// The `element.after(...nodes)` method (the ChildNode family).
fn after_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    insert_around_shim(this, args, context, true)
}

/// The shared `append`/`prepend` body (the ParentNode family): the nodes
/// (strings build text nodes — in argument order) are appended to or
/// prepended on the element's children and the call reads `undefined`.
/// Each node moves out of its old parent; a node that is the element
/// itself or one of its ancestors fails closed (the cycle guard — the
/// browser's HierarchyRequestError rides a plain `TypeError`, the D76
/// posture). Works on a detached element (the probe-measured shape).
fn append_family_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
    prepend: bool,
) -> JsResult<JsValue> {
    let who = if prepend { "prepend" } else { "append" };
    let element = require_element(this, context, who)?;
    let nodes = coerce_child_nodes(args, who, context)?;
    for node in &nodes {
        reject_ancestor_cycle(&element, node, who, context)?;
    }
    for node in &nodes {
        if let Some(old_parent) = state_parent(&node_state(node, context)?, context)? {
            detach(&old_parent, node, context)?;
        }
    }
    if prepend {
        kids_with_run_inserted(&element, 0, &nodes, context)?;
    } else {
        let state = node_state(&element, context)?;
        let kids = state_kids(&state, context)?;
        for node in &nodes {
            kids.push(node.clone(), context)?;
        }
    }
    for node in &nodes {
        let node_state = node_state(node, context)?;
        node_state.set(
            JsString::from("parent"),
            JsValue::from(element.clone()),
            true,
            context,
        )?;
    }
    Ok(JsValue::undefined())
}

/// The `element.append(...nodes)` method (the ParentNode family).
fn append_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    append_family_shim(this, args, context, false)
}

/// The `element.prepend(...nodes)` method (the ParentNode family).
fn prepend_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    append_family_shim(this, args, context, true)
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
    let value = attrs.get(attribute_name_key(&name), context)?;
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
    attrs.set(attribute_name_key(&name), value.clone(), true, context)?;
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
    let value = attrs.get(attribute_name_key(&name), context)?;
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
    attrs.delete_property_or_throw(attribute_name_key(&name), context)?;
    Ok(JsValue::undefined())
}

/// The `element.click()` method: dispatches one bubbling, cancelable
/// `click` event over the element (the browser semantics; v0 dispatch is
/// single-target, so `bubbles` is inert — recorded) and returns
/// `undefined`. This is the script-side button-activation primitive (D58).
fn click_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let element = require_element(this, context, "click")?;
    let event = events::make_event(context, "click".to_owned(), true, true, false, None)?;
    // Script-originated: the caller's JS frame keeps the stack busy through
    // the dispatch, so the jobs defer to the script task's end (D115).
    events::dispatch_event_object(context, &element, &event, events::DispatchDrain::Deferred)?;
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
            set_element_text(&node, text, context)?;
        }
        _ => return Err(type_error("textContent requires an element or a text node")),
    }
    Ok(JsValue::undefined())
}

/// The `nodeValue`/`data` getter: a text node's own data; `null` on an
/// element or the document (the probe-measured browser shape — the D105
/// list's text-value read). A borrowed receiver fails closed through the
/// node-state gate (the D56 class).
fn node_value_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let node = this
        .as_object()
        .ok_or_else(|| type_error("nodeValue called without a node"))?;
    let state = node_state(&node, context)?;
    match state_kind(&state, context)? {
        KIND_TEXT => Ok(JsValue::from(JsString::from(state_text(&state, context)?))),
        _ => Ok(JsValue::null()),
    }
}

/// The `nodeValue`/`data` setter: a text node's own data (the D83 tick
/// mirrors it at the next tick — the `textContent` setter's shape). A
/// non-string fails closed (the D58/D90 posture — the browser's ToString
/// coercion recorded). Elements and the document carry a getter-only
/// accessor (the D93 discipline — the browser's lenient no-op recorded).
fn node_value_set_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let node = this
        .as_object()
        .ok_or_else(|| type_error("nodeValue called without a node"))?;
    let state = node_state(&node, context)?;
    if state_kind(&state, context)? != KIND_TEXT {
        return Err(type_error("nodeValue can only be set on a text node"));
    }
    let text = require_string(args.get_or_undefined(0), "nodeValue")?;
    state.set(JsString::from("text"), JsString::from(text), true, context)?;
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

/// The `firstElementChild`/`lastElementChild` reader: `edge` 0 =
/// first, −1 = last, scanning the kids list from that edge toward the
/// middle and returning the first **element** child (the D111
/// element-aware edge reads — the probe-measured browser shape skips
/// the non-element children). `null` when no element child exists;
/// a non-object entry fails closed (the D56 tamper class).
fn edge_element_child_get_shim(
    this: &JsValue,
    edge: i64,
    who: &str,
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_node, state, _kind) = require_tree_node(this, who, context)?;
    let kids = state_kids(&state, context)?;
    let length = kids.length(context)?;
    let mut index = if edge == 0 { 0_i64 } else { length as i64 - 1 };
    let step = if edge == 0 { 1_i64 } else { -1_i64 };
    while index >= 0 && index < length as i64 {
        let value = kids.at(index, context)?;
        let object = value
            .as_object()
            .ok_or_else(|| type_error("the DOM children list is malformed"))?;
        let child_state = node_state(&object, context)?;
        if state_kind(&child_state, context)? == KIND_ELEMENT {
            return Ok(JsValue::from(object));
        }
        index += step;
    }
    Ok(JsValue::null())
}

/// The `firstElementChild` getter: the first element child or `null`.
fn first_element_child_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    edge_element_child_get_shim(this, 0, "firstElementChild", context)
}

/// The `lastElementChild` getter: the last element child or `null`.
fn last_element_child_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    edge_element_child_get_shim(this, -1, "lastElementChild", context)
}

/// The `previousElementSibling` getter: the previous element sibling
/// or `null` (the D111 element-aware sibling read).
fn previous_element_sibling_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    sibling_at_step(this, -1, true, "previousElementSibling", context)
}

/// The `nextElementSibling` getter: the next element sibling or
/// `null` (the D111 element-aware sibling read).
fn next_element_sibling_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    sibling_at_step(this, 1, true, "nextElementSibling", context)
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
                .evaluate(
                    "document.nodeType + ',' \
                     + (document.body.parentNode === document.documentElement)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("9,true".to_owned()),
            "the document carries nodeType 9 and the body's parent is the document element"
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
    fn should_alias_self_to_the_global_object_when_installed() {
        // The D131 G2 gap: testharness.js:5208 reads `self` — the browser's
        // `self === window === globalThis` identity.
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("self === window && self === globalThis")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "self aliases the realm's global object (the D131 G2 gap)"
        );
    }

    #[test]
    fn should_expose_the_top_level_window_hierarchy_globals_when_installed() {
        // The D131 G3 gap: testharness.js `_forEach_windows` walks
        // `w.parent` and reads `window.opener` — a top-level window is its
        // own parent and top, with no opener and no frames.
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("window.parent === window && window.top === window")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "a top-level window is its own parent and top (the D131 G3 gap)"
        );
        assert_eq!(
            engine
                .evaluate("window.opener === null")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "a top-level window has no opener"
        );
        assert_eq!(
            engine
                .evaluate("window.frames.length + ',' + window.length")
                .expect("valid source evaluates"),
            ScriptValue::String("0,0".to_owned()),
            "a top-level window has no frames"
        );
    }

    #[test]
    fn should_expose_the_document_ready_state_as_complete() {
        // The D131 G6 gap: testharness.js reads `document.readyState` to
        // decide whether the output pass waits for the load event. The
        // realm hydrates the whole document before the script pass, so the
        // document reports complete (the loading/interactive transitions
        // are a recorded refinement; the load event itself is the D131 G7
        // gap).
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("document.readyState")
                .expect("valid source evaluates"),
            ScriptValue::String("complete".to_owned()),
            "the document reports its ready state"
        );
        assert_eq!(
            engine
                .evaluate("document.readyState = 'loading'; document.readyState")
                .expect("valid source evaluates"),
            ScriptValue::String("complete".to_owned()),
            "the accessor is getter-only (the D93 accessor semantics — a sloppy-mode assignment is ignored)"
        );
    }

    #[test]
    fn should_create_an_element_when_create_element_ns_is_called() {
        // The D131 G4 gap: testharness.js builds its output nodes with
        // `createElementNS`. The v0 surface creates the element by its
        // local name (the namespace is accepted and recorded, not modeled —
        // the realm keeps no namespace state).
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElementNS('http://www.w3.org/1999/xhtml', 'div'); \
                     el.tagName + ',' + el.nodeType"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("DIV,1".to_owned()),
            "the created element carries the qualified name's local part as its tag"
        );
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElementNS('http://www.w3.org/1999/xhtml', 'p'); \
                     p.textContent = 'x'; document.body.appendChild(p); \
                     document.body.lastChild.textContent"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("x".to_owned()),
            "the created element joins the tree like a createElement element"
        );
        assert_eq!(
            engine
                .evaluate(
                    "var r = document.createElementNS('http://www.w3.org/2000/svg', 'svg:rect'); \
                     r.tagName"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("RECT".to_owned()),
            "a prefixed qualified name contributes its local part (after the colon)"
        );
    }

    #[test]
    fn should_fail_closed_when_create_element_ns_receives_bad_arguments() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.createElementNS(42, 'div')")
            .expect_err("a non-string namespace fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("createElementNS"),
            "the failure names the binding, got {error:?}"
        );
        let error = engine
            .evaluate("document.createElementNS('http://www.w3.org/1999/xhtml', '')")
            .expect_err("an empty qualified name fails closed");
        assert!(
            message(&error).contains("createElementNS"),
            "the empty-name gate names the binding, got {error:?}"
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
    fn should_create_a_detached_attribute_node_with_the_lowercased_name() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var a = document.createAttribute('data-X'); \
                     a.name + ',' + JSON.stringify(a.value) + ',' + a.nodeType + ',' \
                         + (a.ownerElement === null) + ',' + (a.parentNode === null) + ',' \
                         + JSON.stringify(a.textContent) + ',' \
                         + Object.prototype.toString.call(a)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("data-x,\"\",2,true,true,\"\",[object Object]".to_owned()),
            "createAttribute builds a detached Attr node under the lowercased name (the \
             probe-measured browser shape — the realm keeps plain objects, the D58/D91 \
             posture; the browser's [object Attr] recorded)"
        );
    }

    #[test]
    fn should_fail_closed_when_create_attribute_receives_a_non_string_or_an_empty_name() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let sources = [
            "document.createAttribute(42);",
            "document.createAttribute();",
            "document.createAttribute('');",
        ];
        for source in sources {
            let error = engine
                .evaluate(source)
                .expect_err(&format!("{source} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
            assert!(
                message(&error).contains("createAttribute"),
                "{source} the failure names the binding, got {error:?}"
            );
        }
    }

    #[test]
    fn should_lower_case_the_created_attribute_name_ascii_only() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("document.createAttribute('foÖO').name")
                .expect("valid source evaluates"),
            ScriptValue::String("foÖo".to_owned()),
            "the construction site lowercases ASCII-only (the D120 rule — the Ö rides)"
        );
    }

    #[test]
    fn should_keep_the_document_creation_family_this_insensitive() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var f = document.createAttribute; \
                     f('zz').name"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("zz".to_owned()),
            "the creator ignores its receiver (the createElement family posture — the \
             browser's Illegal invocation recorded as a divergence)"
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
    fn should_lowercase_the_attribute_name_when_set_attribute_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('fooBAR', '1'); \
                     el.getAttributeNames().join(',') + '|' + el.attributes.item(0).name + '|' \
                         + el.getAttribute('foobar')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("foobar|foobar|1".to_owned()),
            "the write site ASCII-lowercases the name (the D58 recorded HTML attribute-name \
             rule — the probe-measured browser shape: setAttribute('fooBAR','1') stores \
             foobar)"
        );
    }

    #[test]
    fn should_read_an_attribute_case_insensitively_when_get_attribute_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('foo', '2'); \
                     el.getAttribute('FOO') + ',' + el.getAttribute('fOo') + ',' \
                         + (el.getAttribute('FOOBAR') === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("2,2,true".to_owned()),
            "the read site lowercases the given name (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_find_and_remove_an_attribute_case_insensitively_when_the_rule_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('bar', '1'); \
                     var has = el.hasAttribute('BAR'); \
                     el.removeAttribute('BAR'); \
                     has + ',' + el.hasAttribute('bar') + ',' \
                         + (el.getAttribute('bar') === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,false,true".to_owned()),
            "hasAttribute and removeAttribute ride the lowercased lookup (the probe-measured \
             browser shape)"
        );
    }

    #[test]
    fn should_keep_non_ascii_characters_in_the_attribute_name() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('foÖO', '1'); \
                     el.attributes.item(0).name + ',' + el.getAttribute('FOÖO') + ',' \
                         + el.getAttribute('foÖo') + ',' + (el.getAttribute('fooo') === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("foÖo,1,1,true".to_owned()),
            "the lowercasing is ASCII-only — Ö rides as given, the ASCII O lowercases (the \
             probe-measured browser shape: foÖO stores foÖo)"
        );
    }

    #[test]
    fn should_replace_the_same_lowercased_name_when_set_attribute_runs_twice() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('dup', '1'); \
                     el.setAttribute('DUP', '2'); \
                     el.getAttributeNames().join(',') + '|' + el.getAttribute('dup') + '|' \
                         + el.getAttributeNames().length"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("dup|2|1".to_owned()),
            "the lowercased name rides the same key — the second set replaces the first (the \
             probe-measured browser shape)"
        );
    }

    #[test]
    fn should_keep_the_class_list_surface_consistent_over_the_lowercased_class_name() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('CLASS', 'p q'); \
                     var has = el.classList.contains('q'); \
                     el.classList.add('r'); \
                     el.className + '|' + el.getAttribute('class') + '|' + has"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("p q r|p q r|true".to_owned()),
            "the classList cache and the className reflection ride the lowercased 'class' \
             name (the probe-measured browser shape)"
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
                     (document.body.parentElement === document.documentElement) + ',' + \
                     (document.documentElement.parentElement === null) + ',' + \
                     (detached.parentElement === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true".to_owned()),
            "parentElement is the parent only when it is an element (the body's \
             parent is the root element; the root's parent is the document, which \
             is not an element; a detached node has none)"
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

    #[test]
    fn should_read_first_and_last_element_child_and_null_when_no_element_children() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var t1 = document.createTextNode('t1'); \
                     var a = document.createElement('span'); \
                     var t2 = document.createTextNode('t2'); \
                     var b = document.createElement('b'); \
                     p.appendChild(t1); p.appendChild(a); p.appendChild(t2); p.appendChild(b); \
                     var to = document.createElement('i'); \
                     to.appendChild(document.createTextNode('x')); \
                     var em = document.createElement('u'); \
                     (p.firstElementChild === a) + ',' + (p.lastElementChild === b) + ',' + \
                     (to.firstElementChild === null) + ',' + (to.lastElementChild === null) + ',' + \
                     (em.firstElementChild === null) + ',' + (em.lastElementChild === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true,true,true".to_owned()),
            "firstElementChild/lastElementChild read the element children and null when \n             no element child exists (the D111 element-aware edge reads)"
        );
    }

    #[test]
    fn should_skip_non_element_siblings_when_reading_element_siblings() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var t1 = document.createTextNode('t1'); \
                     var a = document.createElement('span'); \
                     var t2 = document.createTextNode('t2'); \
                     var b = document.createElement('b'); \
                     p.appendChild(t1); p.appendChild(a); p.appendChild(t2); p.appendChild(b); \
                     (a.previousElementSibling === null) + ',' + (a.nextElementSibling === b) + ',' + \
                     (b.previousElementSibling === a) + ',' + (b.nextElementSibling === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true".to_owned()),
            "previousElementSibling/nextElementSibling skip the non-element siblings \n             and null at the ends (the D111 element-aware sibling reads)"
        );
    }

    #[test]
    fn should_return_null_element_reads_when_detached() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var d = document.createElement('s'); \
                     (d.firstElementChild === null) + ',' + (d.lastElementChild === null) + ',' + \
                     (d.previousElementSibling === null) + ',' + (d.nextElementSibling === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true".to_owned()),
            "a detached element reads null on every element-aware read"
        );
    }

    #[test]
    fn should_leave_the_element_reads_absent_on_text_nodes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var t = document.createTextNode('x'); \
                     ('firstElementChild' in t) + ',' + ('lastElementChild' in t) + ',' + \
                     ('previousElementSibling' in t) + ',' + ('nextElementSibling' in t) + ',' + \
                     typeof t.firstElementChild + ',' + typeof t.nextElementSibling"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("false,false,false,false,undefined,undefined".to_owned()),
            "the four element-aware reads are absent on text nodes (the probe-measured \n             browser shape — the realm keeps the D105 element-only attachment)"
        );
    }

    #[test]
    fn should_be_getter_only_for_the_element_reads_sloppy_ignored_and_strict_throwing() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var p = document.createElement('div'); \
                 var a = document.createElement('span'); \
                 p.appendChild(a); \
                 p.firstElementChild = 'x'; \
                 p.previousElementSibling = 'y'; \
                 window.__kept = (p.firstElementChild === a) + ',' + (p.previousElementSibling === null);"
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__kept").expect("valid source"),
            ScriptValue::String("true,true".to_owned()),
            "a sloppy-mode assignment is silently ignored (the D93/D102 accessor shape)"
        );
        let error = engine
            .evaluate(
                "'use strict'; \
                 var p = document.createElement('div'); \
                 p.firstElementChild = 'x';",
            )
            .expect_err("a strict-mode assignment throws");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_the_element_reads_run_over_a_tampered_children_list() {
        let mut engine = JsEngine::new().expect("the engine builds");
        // The D56 tamper class: a non-object entry in the kids list fails
        // the element-aware reads closed instead of serving a wrong node.
        let sources = [
            "var p = document.createElement('div'); \
             var a = document.createElement('span'); \
             var t = document.createTextNode('x'); \
             p.appendChild(a); p.appendChild(t); \
             p.__rowser_script_dom.kids[0] = 42; \
             p.firstElementChild;",
            "var p = document.createElement('div'); \
             var t = document.createTextNode('x'); \
             p.appendChild(t); \
             p.__rowser_script_dom.kids[0] = 'nope'; \
             p.lastElementChild;",
            "var p = document.createElement('div'); \
             var a = document.createElement('span'); \
             p.appendChild(a); \
             p.__rowser_script_dom.kids[1] = 42; \
             a.nextElementSibling;",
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
    fn should_fail_closed_on_a_borrowed_element_read_receiver() {
        let mut engine = JsEngine::new().expect("the engine builds");
        // The accessors must exist first (a proper red — otherwise the
        // absent-descriptor `TypeError` rides, the D103/D104 noted class).
        assert_eq!(
            engine
                .evaluate(
                    "(Object.getOwnPropertyDescriptor(document.body, 'firstElementChild') !== undefined) + ',' + \
                     (Object.getOwnPropertyDescriptor(document.body, 'nextElementSibling') !== undefined)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true".to_owned()),
            "the element-aware accessors are installed on elements"
        );
        let error = engine
            .evaluate(
                "var get = Object.getOwnPropertyDescriptor(document.body, 'firstElementChild').get; \
                 get.call({});"
            )
            .expect_err("a borrowed receiver fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_insert_a_child_before_a_reference_and_report_the_parent_and_identity() {
        let mut engine = JsEngine::new().expect("the engine builds");
        // The methods must exist first (a proper red — otherwise the
        // absent-surface `TypeError` rides, the D103/D104/D105 noted class).
        assert_eq!(
            engine
                .evaluate(
                    "typeof document.body.insertBefore === 'function' && \
                     typeof document.body.replaceChild === 'function' && \
                     typeof document.body.cloneNode === 'function' && \
                     typeof document.body.contains === 'function'"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the mutation-family methods are installed on elements"
        );
        assert_eq!(
            engine
                .evaluate(
                    "var holder = document.createElement('div'); \
                     var a = document.createElement('a'); \
                     var b = document.createElement('b'); \
                     var c = document.createElement('c'); \
                     holder.appendChild(a); \
                     holder.appendChild(b); \
                     var returned = holder.insertBefore(c, a); \
                     (returned === c) + ',' + (holder.firstChild === c) + ',' + \
                     (c.nextSibling === a) + ',' + (c.parentNode === holder)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true".to_owned()),
            "insertBefore places the node before the reference and links the parent"
        );
        assert_eq!(
            engine
                .evaluate(
                    "var old = document.createElement('div'); \
                     var moving = document.createElement('m'); \
                     old.appendChild(moving); \
                     var anchor = document.createElement('an'); \
                     document.body.appendChild(anchor); \
                     document.body.insertBefore(moving, anchor); \
                     (old.childNodes.length === 0) + ',' + (moving.nextSibling === anchor) + \
                     ',' + (moving.parentNode === document.body)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true".to_owned()),
            "insertBefore moves a node already in the tree"
        );
    }

    #[test]
    fn should_append_when_the_insert_before_reference_is_null_or_undefined() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var x = document.createElement('x'); \
                     var y = document.createElement('y'); \
                     var z = document.createElement('z'); \
                     document.body.appendChild(x); \
                     document.body.insertBefore(y, null); \
                     document.body.insertBefore(z, undefined); \
                     (document.body.lastChild === z) + ',' + (y.nextSibling === z) + ',' + \
                     (z.parentNode === document.body)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true".to_owned()),
            "a null or undefined reference appends at the end (the browser shape)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_insert_before_reference_is_not_a_child() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var holder = document.createElement('div'); \
                 var x = document.createElement('x'); \
                 var foreign = document.createElement('f'); \
                 holder.appendChild(x); \
                 holder.insertBefore(x, foreign);",
            )
            .expect_err("a foreign reference fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("insertBefore"),
            "the failure names the binding, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_when_insert_before_receives_a_non_node() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.body.insertBefore(42, null);")
            .expect_err("a non-node child fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("insertBefore"),
            "the failure names the binding, got {error:?}"
        );
    }

    #[test]
    fn should_replace_a_child_in_place_and_return_the_old_child() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var holder = document.createElement('div'); \
                     var old = document.createElement('old'); \
                     var fresh = document.createElement('fresh'); \
                     holder.appendChild(old); \
                     var returned = holder.replaceChild(fresh, old); \
                     (returned === old) + ',' + (holder.firstChild === fresh) + ',' + \
                     (fresh.parentNode === holder) + ',' + (old.parentNode === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true".to_owned()),
            "replaceChild swaps the node in place, detaches the old, returns it"
        );
    }

    #[test]
    fn should_move_a_descendant_out_when_replace_child_receives_it() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var holder = document.createElement('div'); \
                     var inner = document.createElement('inner'); \
                     var deep = document.createElement('deep'); \
                     inner.appendChild(deep); \
                     holder.appendChild(inner); \
                     var returned = holder.replaceChild(deep, inner); \
                     (returned === inner) + ',' + (holder.firstChild === deep) + ',' + \
                     (deep.parentNode === holder) + ',' + (inner.childNodes.length === 0)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true".to_owned()),
            "a new child inside the old child's subtree moves out (the probe-measured shape)"
        );
    }

    #[test]
    fn should_return_the_child_unchanged_when_replace_child_receives_the_same_node() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var holder = document.createElement('div'); \
                     var p = document.createElement('p'); \
                     holder.appendChild(p); \
                     var returned = holder.replaceChild(p, p); \
                     (returned === p) + ',' + (holder.childNodes.length === 1) + ',' + \
                     (holder.firstChild === p) + ',' + (p.parentNode === holder)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true".to_owned()),
            "replaceChild(node, node) is a no-op returning the node (the probe-measured shape)"
        );
    }

    #[test]
    fn should_fail_closed_when_replace_child_receives_a_foreign_old_child_or_a_non_node() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var holder = document.createElement('div'); \
                 var x = document.createElement('x'); \
                 var foreign = document.createElement('f'); \
                 holder.appendChild(x); \
                 holder.replaceChild(x, foreign);",
            )
            .expect_err("a foreign old child fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("replaceChild"),
            "the failure names the binding, got {error:?}"
        );
        let error = engine
            .evaluate("document.body.replaceChild(42, document.body.firstChild);")
            .expect_err("a non-node new child fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("replaceChild"),
            "the failure names the binding, got {error:?}"
        );
    }

    #[test]
    fn should_clone_shallow_and_deep_with_distinct_identity_and_copied_attributes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var src = document.createElement('section'); \
                     src.setAttribute('id', 's1'); \
                     var t = document.createTextNode('hi'); \
                     var inner = document.createElement('b'); \
                     inner.appendChild(t); \
                     src.appendChild(inner); \
                     var shallow = src.cloneNode(false); \
                     var deep = src.cloneNode(true); \
                     (shallow.childNodes.length === 0) + ',' + \
                     (shallow.getAttribute('id') === 's1') + ',' + \
                     (shallow.parentNode === null) + ',' + \
                     (deep.childNodes.length === 1) + ',' + \
                     (deep.textContent === 'hi') + ',' + \
                     (deep.firstChild !== inner) + ',' + \
                     (deep.tagName === 'SECTION') + ',' + \
                     (deep.getAttribute('id') === 's1') + ',' + \
                     (src.cloneNode().childNodes.length === 0)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true,true,true,true,true,true".to_owned()),
            "shallow clones copy attributes only; deep clones rebuild the subtree with distinct identity"
        );
    }

    #[test]
    fn should_fail_closed_when_clone_node_deep_is_not_a_boolean() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.body.cloneNode(42);")
            .expect_err("a non-boolean deep flag fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("cloneNode"),
            "the failure names the binding, got {error:?}"
        );
    }

    #[test]
    fn should_report_tree_membership_when_contains_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var holder = document.createElement('div'); \
                     var child = document.createElement('span'); \
                     var grand = document.createElement('i'); \
                     child.appendChild(grand); \
                     holder.appendChild(child); \
                     var detached = document.createElement('d'); \
                     holder.contains(holder) + ',' + \
                     holder.contains(child) + ',' + \
                     holder.contains(grand) + ',' + \
                     holder.contains(detached) + ',' + \
                     holder.contains(document.body)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,false,false".to_owned()),
            "contains is inclusive of self and its descendants only"
        );
    }

    #[test]
    fn should_fail_closed_when_contains_receives_a_non_node_and_read_null_as_false() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.body.contains(42);")
            .expect_err("a non-node argument fails closed (the browser TypeError shape)");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("contains"),
            "the failure names the binding, got {error:?}"
        );
        assert_eq!(
            engine
                .evaluate("document.body.contains(null) + ',' + document.body.contains(undefined)")
                .expect("valid source evaluates"),
            ScriptValue::String("false,false".to_owned()),
            "null and undefined read false (the browser's nullable shape)"
        );
    }

    #[test]
    fn should_fail_closed_on_a_borrowed_mutation_receiver() {
        let mut engine = JsEngine::new().expect("the engine builds");
        // Each method must exist first (a proper red — otherwise the
        // absent-descriptor `TypeError` rides, the D103/D104/D105 noted class).
        for name in ["insertBefore", "replaceChild", "cloneNode", "contains"] {
            assert_eq!(
                engine
                    .evaluate(&format!(
                        "Object.getOwnPropertyDescriptor(document.body, '{name}') !== undefined"
                    ))
                    .expect("valid source evaluates"),
                ScriptValue::Boolean(true),
                "{name} is installed on elements"
            );
            let error = engine
                .evaluate(&format!(
                    "Object.getOwnPropertyDescriptor(document.body, '{name}').value.call({{}});"
                ))
                .expect_err(&format!("a borrowed {name} receiver fails closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_fail_closed_when_a_mutation_reads_a_tampered_kids_list() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let sources = [
            "var p = document.createElement('div'); \
             var real = document.createElement('r'); \
             p.__rowser_script_dom.kids.push(real); \
             p.__rowser_script_dom.kids.unshift('nope'); \
             document.body.appendChild(p); \
             p.contains(document.body);",
            "var p = document.createElement('div'); \
             var real = document.createElement('r'); \
             p.__rowser_script_dom.kids.push(real); \
             p.__rowser_script_dom.kids.unshift('nope'); \
             document.body.appendChild(p); \
             p.replaceChild(document.createElement('x'), real);",
            "var p = document.createElement('div'); \
             var real = document.createElement('r'); \
             p.__rowser_script_dom.kids.push(real); \
             p.__rowser_script_dom.kids.unshift('nope'); \
             document.body.appendChild(p); \
             p.insertBefore(document.createElement('x'), real);",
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
    fn should_expose_the_document_element_head_and_body_tree_when_installed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "document.documentElement.tagName + ',' \
                     + (document.documentElement.parentNode === document) + ',' \
                     + document.head.tagName + ',' \
                     + (document.head.parentNode === document.documentElement) + ',' \
                     + (document.body.parentNode === document.documentElement) + ',' \
                     + (document.documentElement === document.documentElement)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("HTML,true,HEAD,true,true,true".to_owned()),
            "the realm carries the browser tree: document > html > (head, body), with \
             identity-stable reads"
        );
    }

    #[test]
    fn should_read_the_head_as_null_when_removed_and_readable_again_when_restored() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var head = document.head; \
                     document.documentElement.removeChild(head); \
                     var gone = (document.head === null); \
                     document.documentElement.appendChild(head); \
                     gone + ',' + (document.head === head)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true".to_owned()),
            "a removed head reads null (the probe-measured browser shape) and the \
             restored element reads back with its identity"
        );
    }

    #[test]
    fn should_fail_closed_when_the_document_root_is_tampered_away() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.__rowser_script_dom.kids = [];")
            .and_then(|_| engine.evaluate("document.documentElement"))
            .expect_err("a tampered-away root fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate(
                "document.__rowser_script_dom.kids.push(42); \
                 document.documentElement",
            )
            .expect_err("a non-object root entry fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate(
                "var d = document.createElement('div'); \
                 document.__rowser_script_dom.kids = [d]; \
                 document.documentElement",
            )
            .expect_err("a non-html root element fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_read_the_title_from_the_first_title_element_in_document_order() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var headTitle = document.createElement('title'); \
                     headTitle.textContent = 'T'; \
                     document.head.appendChild(headTitle); \
                     var bodyTitle = document.createElement('title'); \
                     bodyTitle.textContent = 'B'; \
                     document.body.appendChild(bodyTitle); \
                     document.title + ',' + (document.head.lastChild === headTitle) + ',' \
                     + (document.head.removeChild(headTitle), document.title === 'B')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("T,true,true".to_owned()),
            "the title reads the first title element in document order — the head \
             title wins over a body title, and after its removal the body title \
             reads (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_read_an_empty_title_when_no_title_element_exists() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("JSON.stringify(document.title)")
                .expect("valid source evaluates"),
            ScriptValue::String("\"\"".to_owned()),
            "a document without a title element reads the empty string"
        );
    }

    #[test]
    fn should_replace_the_title_children_when_the_title_setter_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var t = document.createElement('title'); \
                     t.appendChild(document.createTextNode('x')); \
                     document.head.appendChild(t); \
                     document.title = 'new'; \
                     document.title + ',' + t.childNodes.length + ',' \
                     + (t.firstChild.textContent === 'new') + ',' \
                     + (document.head.lastChild === t)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("new,1,true,true".to_owned()),
            "the setter replaces the found title's children with one text node and \
             keeps the element's identity and position"
        );
    }

    #[test]
    fn should_append_a_new_title_to_the_head_end_when_the_setter_finds_none() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "document.title = 'R'; \
                     var created = document.head.lastChild; \
                     created.tagName + ',' + created.textContent + ',' \
                     + (document.title === 'R')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("TITLE,R,true".to_owned()),
            "without a title element the setter appends a new one at the head's end \
             (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_be_inert_when_the_title_setter_runs_without_a_head() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "document.documentElement.removeChild(document.head); \
                     try { document.title = 'Z'; } catch (e) { window.__threw = e; } \
                     (window.__threw === undefined) + ',' + JSON.stringify(document.title)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,\"\"".to_owned()),
            "the setter without a head is inert — no throw, no title (the \
             probe-measured browser shape)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_title_setter_receives_a_non_string() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.title = 42;")
            .expect_err("a non-string title fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("title"),
            "the failure names the binding, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_on_a_tampered_entry_in_the_title_walk() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.body.__rowser_script_dom.kids.push(42); document.title")
            .expect_err("a non-object title-walk entry fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    // --- ChildNode/ParentNode family (leg 101, D109 — the D106 recorded
    // list's remove/replaceWith/before/after/append/prepend items) ---

    #[test]
    fn should_remove_the_element_from_its_parent_when_remove_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        // The method must exist first (a proper red — otherwise the
        // absent-surface `TypeError` rides, the D103/D104 noted class).
        assert_eq!(
            engine
                .evaluate("typeof document.body.remove")
                .expect("valid source evaluates"),
            ScriptValue::String("function".to_owned()),
            "the remove method is installed on elements"
        );
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var a = document.createElement('i'); \
                     var b = document.createElement('i'); \
                     p.appendChild(a); p.appendChild(b); \
                     var ret = a.remove(); \
                     (ret === undefined) + ',' + p.childNodes.length + ',' + \
                     (a.parentNode === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,1,true".to_owned()),
            "remove detaches the element from its parent and reads undefined"
        );
    }

    #[test]
    fn should_be_a_no_op_when_remove_runs_on_a_detached_element() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var d = document.createElement('i'); \
                     var ret = d.remove(); \
                     (ret === undefined) + ',' + (d.parentNode === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true".to_owned()),
            "a detached remove is a no-op (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_replace_the_element_in_place_when_replace_with_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var a = document.createElement('i'); \
                     var ref = document.createElement('i'); \
                     var b = document.createElement('i'); \
                     p.appendChild(a); p.appendChild(ref); p.appendChild(b); \
                     var x = document.createElement('i'); \
                     var ret = ref.replaceWith(x); \
                     var r1 = document.createElement('i'); \
                     b.replaceWith(r1, 'rs'); \
                     (ret === undefined) + ',' + (p.childNodes[1] === x) + ',' + \
                     (p.childNodes.length === 4) + ',' + (p.childNodes[2] === r1) + ',' + \
                     (p.childNodes[3].nodeType === 3 && p.childNodes[3].textContent === 'rs')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true,true".to_owned()),
            "replaceWith swaps the element in place, takes several nodes in \n             order, and string arguments become text nodes"
        );
    }

    #[test]
    fn should_remove_the_element_when_replace_with_receives_no_arguments() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var a = document.createElement('i'); \
                     var ref = document.createElement('i'); \
                     var b = document.createElement('i'); \
                     p.appendChild(a); p.appendChild(ref); p.appendChild(b); \
                     var ret = ref.replaceWith(); \
                     (ret === undefined) + ',' + p.childNodes.length + ',' + \
                     (p.childNodes[0] === a) + ',' + (p.childNodes[1] === b)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,2,true,true".to_owned()),
            "a zero-argument replaceWith removes the element (the probe-measured shape)"
        );
    }

    #[test]
    fn should_be_a_no_op_when_replace_with_runs_without_a_parent_or_with_itself() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var d = document.createElement('i'); \
                     var x = document.createElement('i'); \
                     d.replaceWith(x); \
                     var s1 = x.parentNode === null; \
                     var p = document.createElement('div'); \
                     var e = document.createElement('i'); \
                     p.appendChild(e); \
                     e.replaceWith(e); \
                     var s2 = p.childNodes.length === 1 && p.childNodes[0] === e; \
                     s1 + ',' + s2"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true".to_owned()),
            "a parentless replaceWith is a no-op and replaceWith(self) leaves the \n             tree unchanged (the probe-measured conservative shapes)"
        );
    }

    #[test]
    fn should_insert_nodes_before_and_after_the_reference_when_before_and_after_run() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var a = document.createElement('i'); \
                     var ref = document.createElement('i'); \
                     var b = document.createElement('i'); \
                     p.appendChild(a); p.appendChild(ref); p.appendChild(b); \
                     var n1 = document.createElement('i'); \
                     var n2 = document.createElement('i'); \
                     var ret = ref.before(n1, 'bs'); \
                     ref.after(n2); \
                     (ret === undefined) + ',' + (p.childNodes.length === 6) + ',' + \
                     (p.childNodes[1] === n1) + ',' + \
                     (p.childNodes[2].nodeType === 3 && p.childNodes[2].textContent === 'bs') + ',' + \
                     (p.childNodes[3] === ref) + ',' + (p.childNodes[4] === n2)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true,true,true".to_owned()),
            "before/after insert the nodes (and string-built text nodes) around \n             the reference in argument order"
        );
    }

    #[test]
    fn should_be_a_no_op_when_before_and_after_run_without_arguments_or_a_parent() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var a = document.createElement('i'); \
                     var ref = document.createElement('i'); \
                     var b = document.createElement('i'); \
                     p.appendChild(a); p.appendChild(ref); p.appendChild(b); \
                     ref.before(); ref.after(); \
                     var s1 = p.childNodes.length === 3; \
                     var d = document.createElement('i'); \
                     var x = document.createElement('i'); \
                     d.before(x); \
                     var s2 = x.parentNode === null; \
                     s1 + ',' + s2"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true".to_owned()),
            "zero-argument and parentless before/after calls are no-ops (the \n             probe-measured browser shapes)"
        );
    }

    #[test]
    fn should_append_and_prepend_nodes_and_strings_when_the_family_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var f = document.createElement('i'); \
                     p.appendChild(f); \
                     var t = document.createTextNode('tt'); \
                     var ret = p.append(t, 'str', ''); \
                     var s1 = (ret === undefined) + ',' + (p.childNodes.length === 4) + ',' + \
                     (p.childNodes[1] === t) + ',' + \
                     (p.childNodes[2].textContent === 'str') + ',' + \
                     (p.childNodes[3].nodeType === 3 && p.childNodes[3].textContent === ''); \
                     var p2 = document.createElement('div'); \
                     var g = document.createElement('i'); \
                     p2.appendChild(g); \
                     p2.prepend('pre'); \
                     var s2 = (p2.childNodes[0].nodeType === 3 && p2.childNodes[0].textContent === 'pre') + ',' + \
                     (p2.childNodes[1] === g); \
                     var d = document.createElement('div'); \
                     d.prepend('q'); \
                     var s3 = d.childNodes.length === 1; \
                     s1 + ',' + s2 + ',' + s3"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true,true,true,true,true".to_owned()),
            "append/prepend take nodes and strings in order (an empty string \n             builds an empty text node) and work on a detached element"
        );
    }

    #[test]
    fn should_move_a_node_out_of_its_old_parent_when_appended() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p1 = document.createElement('div'); \
                     var p2 = document.createElement('div'); \
                     var el = document.createElement('i'); \
                     p1.appendChild(el); \
                     p2.append(el); \
                     var s1 = (el.parentNode === p2) + ',' + (p1.childNodes.length === 0); \
                     var t = document.createTextNode('m'); \
                     p1.appendChild(t); \
                     p2.append(t); \
                     var s2 = (t.parentNode === p2) + ',' + (p1.childNodes.length === 0); \
                     s1 + ',' + s2"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true".to_owned()),
            "an appended node moves out of its old parent (the element and the \n             text-node move shapes)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_family_receives_a_non_node_non_string_argument() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("document.body.append(42)")
            .expect_err("a non-node non-string argument fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        assert!(
            message(&error).contains("append expects a node or a string"),
            "the failure names the binding, got {error:?}"
        );
        let error = engine
            .evaluate("var ref = document.body.appendChild(document.createElement('i')); ref.before(null)")
            .expect_err("a null argument fails closed");
        assert!(
            message(&error).contains("before expects a node or a string"),
            "the failure names the binding, got {error:?}"
        );
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var fails = 0; \
                     try { p.append({}); } catch (e) { fails++; } \
                     try { p.append(undefined); } catch (e) { fails++; } \
                     fails === 2"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "an object and an undefined argument both fail closed (the browser's \n             ToString coercion is the recorded divergence)"
        );
    }

    #[test]
    fn should_fail_closed_when_append_receives_the_element_itself_or_an_ancestor() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var g = document.createElement('div'); \
                     var p = document.createElement('div'); \
                     var el = document.createElement('i'); \
                     g.appendChild(p); p.appendChild(el); \
                     var fails = 0; \
                     try { el.append(el); } catch (e) { fails++; } \
                     try { el.prepend(el); } catch (e) { fails++; } \
                     try { el.append(g); } catch (e) { fails++; } \
                     (fails === 3) + ',' + (el.childNodes.length === 0)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true".to_owned()),
            "self and ancestor appends fail closed (the browser's \n             HierarchyRequestError rides a plain TypeError, the D76 posture)"
        );
    }

    #[test]
    fn should_fail_closed_when_before_receives_an_ancestor_of_the_parent() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var g = document.createElement('div'); \
                     var p = document.createElement('div'); \
                     var el = document.createElement('i'); \
                     g.appendChild(p); p.appendChild(el); \
                     var fails = 0; \
                     try { el.before(g); } catch (e) { fails++; } \
                     try { el.replaceWith(g); } catch (e) { fails++; } \
                     fails === 2"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "a node that is an ancestor of the reference's parent fails closed \n             in before/replaceWith (the cycle guard)"
        );
    }

    #[test]
    fn should_fail_closed_on_the_mixed_self_and_node_append_shapes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var fresh = function () { \
                       var p = document.createElement('div'); \
                       var el = document.createElement('i'); \
                       p.appendChild(el); \
                       var o = document.createElement('b'); \
                       return [p, el, o]; \
                     }; \
                     var f = 0, ok = true, t; \
                     t = fresh(); try { t[1].append(t[1], t[2]); } catch (e) { f++; } \
                     ok = ok && f === 1 && t[0].childNodes.length === 1 && \
                          t[0].childNodes[0] === t[1] && t[2].parentNode === null; \
                     t = fresh(); try { t[1].append(t[2], t[1]); } catch (e) { f++; } \
                     ok = ok && f === 2 && t[0].childNodes.length === 1 && \
                          t[0].childNodes[0] === t[1]; \
                     t = fresh(); try { t[1].prepend(t[1], t[2]); } catch (e) { f++; } \
                     ok = ok && f === 3 && t[0].childNodes.length === 1 && \
                          t[0].childNodes[0] === t[1]; \
                     t = fresh(); try { t[1].prepend(t[2], t[1]); } catch (e) { f++; } \
                     ok = ok && f === 4 && t[0].childNodes.length === 1 && \
                          t[0].childNodes[0] === t[1]; \
                     ok + ',' + f"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,4".to_owned()),
            "the mixed self+node append/prepend shapes fail closed (the \n             leg-120 B1-B4 probe shapes: the browser also throws — DOMException \n             'The new child element contains the parent' — the plain-TypeError \n             taxonomy divergence is the recorded D76 posture; the tree rides \n             unchanged on every throw)"
        );
    }

    #[test]
    fn should_ride_the_realm_shape_on_the_mixed_self_and_node_shapes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var fresh = function () { \
                       var p = document.createElement('div'); \
                       var el = document.createElement('i'); \
                       p.appendChild(el); \
                       var o = document.createElement('b'); \
                       return [p, el, o]; \
                     }; \
                     var t; \
                     t = fresh(); t[1].before(t[1], t[2]); \
                     var b5 = t[0].childNodes.length === 2 && \
                       t[0].childNodes[0] === t[2] && t[0].childNodes[1] === t[1]; \
                     t = fresh(); t[1].after(t[1], t[2]); \
                     var b6 = t[0].childNodes.length === 2 && \
                       t[0].childNodes[0] === t[1] && t[0].childNodes[1] === t[2]; \
                     t = fresh(); t[1].before(t[2], t[1]); \
                     var b7 = t[0].childNodes.length === 2 && \
                       t[0].childNodes[0] === t[2] && t[0].childNodes[1] === t[1]; \
                     t = fresh(); t[1].after(t[2], t[1]); \
                     var b8 = t[0].childNodes.length === 2 && \
                       t[0].childNodes[0] === t[1] && t[0].childNodes[1] === t[2]; \
                     t = fresh(); t[1].replaceWith(t[1], t[2]); \
                     var b9 = t[0].childNodes.length === 1 && \
                       t[0].childNodes[0] === t[2] && t[1].parentNode === null; \
                     t = fresh(); t[1].replaceWith(t[2], t[1]); \
                     var b10 = t[0].childNodes.length === 1 && \
                       t[0].childNodes[0] === t[2] && t[1].parentNode === null; \
                     [b5, b6, b7, b8, b9, b10].join(',')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true,true,true,true".to_owned()),
            "the mixed self+node before/after/replaceWith shapes ride the \n             realm's filter-self + reference-insert shape (the D109 conservative \n             posture; the leg-120 B5-B10 probe shapes). The browser diverges on \n             B5/B8/B9/B10 (measured: the non-self node lands by argument order — \n             self-first after el, self-last before el, the before/after \n             distinction vanishing — and replaceWith mixed keeps the element in \n             the tree); B6/B7 align. The divergences record against the standing \n             posture (the D127 precedent — recorded, not modeled)."
        );
    }

    #[test]
    fn should_fail_closed_on_the_multi_node_mixed_append_shapes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var fresh = function () { \
                       var p = document.createElement('div'); \
                       var el = document.createElement('i'); \
                       p.appendChild(el); \
                       var n1 = document.createElement('b'); \
                       var n2 = document.createElement('u'); \
                       return [p, el, n1, n2]; \
                     }; \
                     var tags = function (list) { \
                       var out = []; \
                       for (var i = 0; i < list.length; i++) out.push(list[i].tagName || '#text'); \
                       return out.join(','); \
                     }; \
                     var shape = function (fn) { \
                       var t = fresh(); \
                       var p = t[0], el = t[1], n1 = t[2], n2 = t[3]; \
                       var res; \
                       try { fn(el, n1, n2); res = 'OK'; } catch (e) { res = 'THROW'; } \
                       var link = function (n) { return n.parentNode ? (n.parentNode.tagName || '#text') : 'null'; }; \
                       return res + ':' + tags(p.childNodes) + ':' + (el.parentNode ? 'P' : 'null') + ':' + link(n1) + ':' + link(n2); \
                     }; \
                     [ \
                       shape(function (el, n1, n2) { el.append(n1, el, n2); }), \
                       shape(function (el, n1, n2) { el.append(el, n1, n2); }), \
                       shape(function (el, n1, n2) { el.append(n1, n2, el); }), \
                       shape(function (el, n1, n2) { el.prepend(n1, el, n2); }), \
                       shape(function (el, n1, n2) { el.prepend(el, n1, n2); }), \
                       shape(function (el, n1, n2) { el.prepend(n1, n2, el); }), \
                       shape(function (el) { el.append(el, el); }), \
                       shape(function (el) { el.append(el, el, el); }), \
                       shape(function (el) { el.prepend(el, el, el); }), \
                       shape(function (el, n1, n2) { el.append(el, n1, n2, el); }) \
                     ].join(' ')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String(
                "THROW:I:P:null:null THROW:I:P:null:null THROW:I:P:null:null \
                 THROW:I:P:null:null THROW:I:P:null:null THROW:I:P:null:null \
                 THROW:I:P:null:null THROW:I:P:null:null THROW:I:P:null:null \
                 THROW:I:P:null:null".to_owned()
            ),
            "the multi-node mixed self+node append/prepend shapes fail closed \
             with the tree unchanged (the leg-121 M1-M6/M17/X1/X2/C8 probe \
             shapes: the browser also throws — DOMException 'The new child \
             element contains the parent' — but the variadic path detaches \
             the receiver from its parent first whenever the call carries \
             2+ arguments (cycle-2 C1-C4/C8 + cycle-3 X1/X2: the receiver's \
             parent null, the receiver's kids empty, the non-self nodes \
             detached; the single-argument pure-self shapes C11/C12/X3 throw \
             with the tree unchanged — the realm aligns there, the existing \
             self/ancestor test covers). The realm's cycle guard rejects \
             self before any mutation; the partial-mutation divergence \
             records against the fail-closed posture (the D127/D128 \
             precedent — recorded, not modeled)."
        );
    }

    #[test]
    fn should_ride_the_realm_shape_on_the_multi_node_mixed_shapes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var fresh = function () { \
                       var p = document.createElement('div'); \
                       var el = document.createElement('i'); \
                       p.appendChild(el); \
                       var n1 = document.createElement('b'); \
                       var n2 = document.createElement('u'); \
                       return [p, el, n1, n2]; \
                     }; \
                     var tags = function (list) { \
                       var out = []; \
                       for (var i = 0; i < list.length; i++) out.push(list[i].tagName || '#text'); \
                       return out.join(','); \
                     }; \
                     var shape = function (fn) { \
                       var t = fresh(); \
                       var p = t[0], el = t[1], n1 = t[2], n2 = t[3]; \
                       var res; \
                       try { fn(el, n1, n2); res = 'OK'; } catch (e) { res = 'THROW'; } \
                       return res + ':' + tags(p.childNodes) + ':' + (el.parentNode ? 'P' : 'null'); \
                     }; \
                     [ \
                       shape(function (el, n1, n2) { el.before(n1, el, n2); }), \
                       shape(function (el, n1, n2) { el.before(el, n1, n2); }), \
                       shape(function (el, n1, n2) { el.before(n1, n2, el); }), \
                       shape(function (el, n1, n2) { el.after(n1, el, n2); }), \
                       shape(function (el, n1, n2) { el.after(el, n1, n2); }), \
                       shape(function (el, n1, n2) { el.after(n1, n2, el); }), \
                       shape(function (el, n1, n2) { el.replaceWith(n1, el, n2); }), \
                       shape(function (el, n1, n2) { el.replaceWith(el, n1, n2); }), \
                       shape(function (el, n1, n2) { el.replaceWith(n1, n2, el); }), \
                       shape(function (el, n1) { el.before(el, el, n1); }), \
                       shape(function (el) { el.replaceWith(el, el); }), \
                       shape(function (el) { el.before(el, el, el); }), \
                       shape(function (el) { el.replaceWith(el, el, el); }), \
                       shape(function (el, n1, n2) { el.before(n1, el, el, n2); }), \
                       shape(function (el, n1, n2) { el.after(n2, el, el, n1); }), \
                       shape(function (el, n1, n2) { el.before(el, n1, n2, el); }), \
                       shape(function (el, n1, n2) { el.replaceWith(el, n1, n2, el); }), \
                       shape(function (el, n1) { el.before(el, 'x', n1); }) \
                     ].join(' ')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String(
                "OK:B,U,I:P OK:B,U,I:P OK:B,U,I:P OK:I,B,U:P OK:I,B,U:P \
                 OK:I,B,U:P OK:B,U:null OK:B,U:null OK:B,U:null OK:B,I:P \
                 OK:I:P OK:I:P OK:I:P OK:B,U,I:P OK:I,U,B:P OK:B,U,I:P \
                 OK:B,U:null OK:#text,B,I:P".to_owned()
            ),
            "the multi-node mixed self+node before/after/replaceWith shapes \
             ride the realm's filter-self + whole-run-insert shape (the D109 \
             conservative posture; the leg-121 M7-M16/M18/X5/X6/C5/C6/C9/ \
             C10/N5 probe shapes). The browser (measured, cycles 1-3): self \
             is skipped and each non-self node lands after el iff it follows \
             the last self in argument order, else before el — the \
             before/after distinction vanishes — and replaceWith mixed \
             keeps the element in the tree; the every-self shapes are \
             conservative no-ops in both (X5/X6 — the D109 B12-B14 anchors \
             extended). The realm aligns on M9/M11/M18/X5/X6/C9 and \
             diverges on M7/M8/M10/M12/M13/M14/M15/M16/C5/C6/C10/N5; the \
             divergences record against the standing posture (the \
             D127/D128 precedent — recorded, not modeled)."
        );
    }

    #[test]
    fn should_fail_closed_when_the_family_receives_the_document() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var ref = document.createElement('i'); \
                     p.appendChild(ref); \
                     var fails = 0; \
                     try { p.append(document); } catch (e) { fails++; } \
                     try { ref.before(document); } catch (e) { fails++; } \
                     fails === 2"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "the document is not an insertable node (the browser's \n             HierarchyRequestError rides a plain TypeError)"
        );
    }

    #[test]
    fn should_fail_closed_on_a_borrowed_receiver_for_the_family() {
        let mut engine = JsEngine::new().expect("the engine builds");
        // The methods must exist first (a proper red).
        assert_eq!(
            engine
                .evaluate(
                    "typeof document.body.remove + ',' + typeof document.body.append + ',' + \
                     typeof document.body.before"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("function,function,function".to_owned()),
            "the family methods are installed on elements"
        );
        let error = engine
            .evaluate("var f = document.body.remove; f.call({})")
            .expect_err("a borrowed receiver fails closed");
        assert!(
            message(&error).contains("remove requires an element"),
            "the receiver validation carries the message, got {error:?}"
        );
        let error = engine
            .evaluate("var a = document.body.append; a.call({}, 'x')")
            .expect_err("a borrowed receiver fails closed");
        assert!(
            message(&error).contains("append requires an element"),
            "the receiver validation carries the message, got {error:?}"
        );
        let error = engine
            .evaluate("var b = document.body.before; b.call({}, 'x')")
            .expect_err("a borrowed receiver fails closed");
        assert!(
            message(&error).contains("before requires an element"),
            "the receiver validation carries the message, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_on_a_tampered_kids_entry_for_the_family() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('div'); \
                     var a = document.createElement('i'); \
                     var ref = document.createElement('i'); \
                     p.appendChild(a); p.appendChild(ref); \
                     p.__rowser_script_dom.kids[0] = 42; \
                     var fails = 0; \
                     try { a.remove(); } catch (e) { fails++; } \
                     try { ref.before(document.createElement('i')); } catch (e) { fails++; } \
                     fails === 2"
                )
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "a tampered kids entry fails closed through the remove/before walks \n             (the D56 tamper class)"
        );
    }

    #[test]
    fn should_keep_the_root_surface_to_remove_and_replace_with() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var fails = 0; \
                     try { document.documentElement.before(document.createElement('i')); } catch (e) { fails++; } \
                     try { document.documentElement.after(document.createElement('i')); } catch (e) { fails++; } \
                     var s1 = fails === 2; \
                     var x = document.createElement('i'); \
                     document.documentElement.replaceWith(x); \
                     var s2 = x.parentNode === document; \
                     x.remove(); \
                     var s3 = x.parentNode === null; \
                     s1 + ',' + s2 + ',' + s3"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,true".to_owned()),
            "root-level before/after fail closed (the probe-measured \n             HierarchyRequestError shape) while remove/replaceWith ride the \n             document's kids list mechanically"
        );
    }

    #[test]
    fn should_read_and_write_the_text_node_value_and_data_as_one_value() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('p'); \n                     var t = document.createTextNode('hello'); \n                     p.appendChild(t); \n                     var r = (t.nodeValue === t.data) + ',' + t.nodeValue + ',' + t.data; \n                     t.nodeValue = 'world'; \n                     var mid = r + ',' + t.nodeValue + ',' + t.data + ',' + p.textContent; \n                     t.data = 'again'; \n                     mid + ',' + t.nodeValue + ',' + p.textContent"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,hello,hello,world,world,world,again,again".to_owned()),
            "nodeValue and data are one writable value on a text node (the probe-measured shape)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_text_node_value_setter_receives_a_non_string() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("var t = document.createTextNode('x'); t.nodeValue = 42;")
            .expect_err("a non-string nodeValue fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_read_null_node_value_on_elements_and_documents() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('p'); \n                     document.body.appendChild(p); \n                     (p.nodeValue === null) + ',' + (document.nodeValue === null) + ',' \n                         + ('data' in p) + ',' + ('data' in document)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,true,false,false".to_owned()),
            "element + document nodeValue read null; data is absent on both (the probe-measured shape)"
        );
    }

    #[test]
    fn should_be_getter_only_sloppy_ignored_and_strict_throwing_for_the_element_node_value() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("var p = document.createElement('p'); p.nodeValue = 'x';")
            .expect("valid source evaluates");
        assert_eq!(
            engine
                .evaluate("p.nodeValue === null")
                .expect("valid source evaluates"),
            ScriptValue::Boolean(true),
            "a sloppy-mode assignment is silently ignored (the D93/D102 accessor shape)"
        );
        let error = engine
            .evaluate("'use strict'; var p = document.createElement('p'); p.nodeValue = 'y';")
            .expect_err("a strict-mode assignment throws");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    // --- text-node event targets (leg 106, D114 — the D57/D61 recorded item:
    // --- "text nodes are in the path but not event targets") ---

    #[test]
    fn should_expose_the_event_trio_on_text_nodes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var t = document.createTextNode('x'); \
                     typeof t.addEventListener + ',' + \
                     typeof t.removeEventListener + ',' + \
                     typeof t.dispatchEvent"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("function,function,function".to_owned()),
            "a text node carries the same event trio as every element (the \n             probe-measured browser shape — Text inherits Node/EventTarget)"
        );
    }

    #[test]
    fn should_not_expose_click_on_text_nodes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate("typeof document.createTextNode('x').click")
                .expect("valid source evaluates"),
            ScriptValue::String("undefined".to_owned()),
            "a text node is not an HTMLElement — it carries no click() (the \n             probe-measured browser shape)"
        );
    }

    #[test]
    fn should_dispatch_to_a_text_node_with_target_and_current_target_as_the_text_node() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('p'); \
                     document.body.appendChild(p); \
                     var t = document.createTextNode('x'); \
                     p.appendChild(t); \
                     var got = ''; \
                     t.addEventListener('x', function (e) { \
                         got = e.type + ',' + (this === t) + ',' + \
                             (e.target === t) + ',' + (e.currentTarget === t) + ',' + e.eventPhase; \
                     }); \
                     t.dispatchEvent(new Event('x')); \
                     got"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("x,true,true,true,2".to_owned()),
            "a text node is a full event target — this/target/currentTarget name it \n             and the at-target phase reads 2 (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_bubble_a_text_node_event_to_ancestor_listeners() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var p = document.createElement('p'); \
                     document.body.appendChild(p); \
                     var t = document.createTextNode('x'); \
                     p.appendChild(t); \
                     var order = ''; \
                     p.addEventListener('x', function (e) { order += 'cap:' + e.eventPhase + ','; }, true); \
                     t.addEventListener('x', function (e) { order += 'tgt:' + e.eventPhase + ','; }); \
                     p.addEventListener('x', function (e) { order += 'bub:' + e.eventPhase; }); \
                     t.dispatchEvent(new Event('x', { bubbles: true })); \
                     order"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("cap:1,tgt:2,bub:3".to_owned()),
            "a bubbling text-node event runs the ancestor capture (1), the text-node \n             at-target (2), and the ancestor bubble (3) (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_remove_a_text_node_listener() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var t = document.createTextNode('x'); \
                     var n = 0; \
                     var f = function () { n += 1; }; \
                     t.addEventListener('y', f); \
                     t.removeEventListener('y', f); \
                     t.dispatchEvent(new Event('y')); \
                     String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("0".to_owned()),
            "removeEventListener removes the text-node registration"
        );
    }

    #[test]
    fn should_dispatch_on_a_detached_text_node_as_its_own_path() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var t = document.createTextNode('d'); \
                     var n = 0; \
                     t.addEventListener('z', function (e) { n += 1; }); \
                     t.dispatchEvent(new Event('z')); \
                     String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1".to_owned()),
            "a detached text node is its own propagation path — its listener fires (the \n             probe-measured browser shape)"
        );
    }

    #[test]
    fn should_fire_a_once_listener_on_a_text_node_only_on_the_first_dispatch() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var t = document.createTextNode('x'); \
                     var n = 0; \
                     t.addEventListener('y', function () { n += 1; }, { once: true }); \
                     t.dispatchEvent(new Event('y')); \
                     t.dispatchEvent(new Event('y')); \
                     String(n)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1".to_owned()),
            "the once option rides the same registration shim on a text node (the D112 shape)"
        );
    }
}
