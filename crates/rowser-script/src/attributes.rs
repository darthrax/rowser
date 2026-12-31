//! The attribute-name + attribute-node surface (the D105 recorded
//! refinement list's `getAttributeNames`/`attributes` item — leg 102,
//! D110). Since D120 the lookups ride the HTML attribute-name rule —
//! `getNamedItem`/`removeNamedItem` ASCII-lowercase the given name before
//! the state read (the D120 rule; `setNamedItem` stores under the Attr's
//! construction-lowercased name — the Attr nodes build from the stored
//! keys).
//!
//! `element.getAttributeNames()` reads the static name list in realm key
//! order (the D83 recorded iteration posture); `element.attributes` reads
//! one stable NamedNodeMap v0 object per element (the D78 classList / D102
//! style identity discipline, cached under [`ATTRIBUTES_PROPERTY`]) that
//! reads the reflected attribute state **live** — `length`, `item`,
//! `getNamedItem`, `setNamedItem`, `removeNamedItem` all resolve through
//! the state at call time (the probe-measured browser liveness). The
//! `Attr` node v0 shape carries `nodeType` 2 + `name`/`value`/
//! `textContent`/`ownerElement`/`parentNode`; `value`/`textContent`
//! write back to the attribute state (the probe-measured reflection).
//!
//! The surfaces are element-only (the D108 posture): text nodes and the
//! document carry neither `attributes` nor `getAttributeNames`. The
//! method shims are safe function pointers (the workspace denies
//! `unsafe_code`, so they capture no state); the map and the Attr nodes
//! carry their element through hidden properties, and a borrowed or
//! malformed receiver fails closed through the same state gate as every
//! other node reader (the D56/D76 discipline). A tampered attribute
//! value fails closed at every reader (the D56 tamper class).
//!
//! A write lands on the attribute state, so the D83 snapshot tick mirrors
//! it into the layout document at the next tick (the D88 recorded
//! mutation-visibility posture) — no layout-side wiring rides here.

use boa_engine::{
    Context, JsArgs, JsObject, JsResult, JsString, JsValue,
    object::{ObjectInitializer, builtins::JsArray},
    property::Attribute,
};

use crate::dom::{
    KIND_ELEMENT, attribute_name_key, native_function, node_state, require_element, require_string,
    state_attrs, state_kind, type_error,
};

/// The per-element hidden property carrying its `attributes` map. The
/// accessor returns one stable object per element (the probe-measured
/// browser shape); page script could inspect or tamper with it — the
/// recorded D56 class.
pub(crate) const ATTRIBUTES_PROPERTY: &str = "__rowser_script_attributes";

/// The map's hidden back-reference to its element. The method shims are
/// function pointers (the workspace denies `unsafe_code`, so they capture
/// no state), so the object carries the element it was built for.
const ATTR_MAP_ELEMENT_PROPERTY: &str = "__rowser_script_attributes_element";

/// The Attr node's hidden marker: an object carrying it is Attr-shaped.
const ATTR_MARKER: &str = "__rowser_script_attr";

/// The Attr node's hidden back-reference to its element.
const ATTR_ELEMENT_PROPERTY: &str = "__rowser_script_attr_element";

/// The Attr node's hidden name (the attribute key it was read under).
const ATTR_NAME_PROPERTY: &str = "__rowser_script_attr_name";

/// The Attr node's hidden value snapshot: the value at build time. The
/// `value` getter reads the attribute state live when the name is
/// present and falls back to the snapshot when absent (the removed-Attr
/// shape — the probe-measured browser reads the removed value).
const ATTR_VALUE_SNAPSHOT_PROPERTY: &str = "__rowser_script_attr_value";

/// Builds one element's `attributes` map: the hidden element
/// back-reference and the NamedNodeMap v0 surface (`length` + `item` +
/// `getNamedItem` + `setNamedItem` + `removeNamedItem`). The object is
/// built once per element and cached under [`ATTRIBUTES_PROPERTY`], so
/// `el.attributes === el.attributes` holds (the browser shape — the
/// probe-measured identity — the D78 classList precedent).
pub(crate) fn build_attributes_cache(
    context: &mut Context,
    element: JsObject,
) -> JsResult<JsObject> {
    let item = native_function(context, "item", map_item_shim);
    let get_named_item = native_function(context, "getNamedItem", map_get_named_item_shim);
    let set_named_item = native_function(context, "setNamedItem", map_set_named_item_shim);
    let remove_named_item = native_function(context, "removeNamedItem", map_remove_named_item_shim);
    let length_get = native_function(context, "length", map_length_get_shim);
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(
            JsString::from(ATTR_MAP_ELEMENT_PROPERTY),
            element,
            Attribute::all(),
        )
        .property(JsString::from("item"), item, Attribute::all())
        .property(
            JsString::from("getNamedItem"),
            get_named_item,
            Attribute::all(),
        )
        .property(
            JsString::from("setNamedItem"),
            set_named_item,
            Attribute::all(),
        )
        .property(
            JsString::from("removeNamedItem"),
            remove_named_item,
            Attribute::all(),
        )
        .accessor(
            JsString::from("length"),
            Some(length_get),
            None,
            Attribute::all(),
        );
    Ok(initializer.build())
}

/// The `element.attributes` getter: the element's stable map object.
/// Fail-closed on a non-element target and on a missing/malformed cached
/// object (the D56 tamper class — the D102 style sibling).
pub(crate) fn attributes_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_element(this, context, "attributes")?;
    let value = element.get(JsString::from(ATTRIBUTES_PROPERTY), context)?;
    value
        .as_object()
        .map(JsValue::from)
        .ok_or_else(|| type_error("the element's attributes map is malformed"))
}

/// The `element.getAttributeNames()` method: the static name list in
/// realm key order (the D83 recorded iteration posture — a re-added name
/// moves to the end, the probe-measured browser shape). Fail-closed on a
/// tampered non-string value (the D56 tamper class).
pub(crate) fn get_attribute_names_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_element(this, context, "getAttributeNames")?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    let names = JsArray::new(context)?;
    for key in attrs.own_property_keys(context)? {
        let name = match key {
            boa_engine::property::PropertyKey::String(text) => text,
            _ => continue,
        };
        let value = attrs.get(name.clone(), context)?;
        if !value.is_string() {
            return Err(type_error("the attribute value is malformed"));
        }
        names.push(name, context)?;
    }
    Ok(JsValue::from(names))
}

/// Resolves the element a `attributes` map method was borrowed onto. The
/// method shims carry no captured state, so the map's hidden
/// back-reference is the identity; a foreign or malformed receiver fails
/// closed (the D56/D76 receiver-marker discipline — the D102 style
/// sibling).
fn require_attr_map_element(
    this: &JsValue,
    who: &str,
    context: &mut Context,
) -> JsResult<JsObject> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without an attributes map")))?;
    let value = object.get(JsString::from(ATTR_MAP_ELEMENT_PROPERTY), context)?;
    let element = value.as_object().ok_or_else(|| {
        type_error(format!(
            "{who} was called on an object that is not an attributes map"
        ))
    })?;
    // The back-reference is element-shaped DOM state; a tampered value
    // fails through the same state gate as every other node reader.
    let state = node_state(&element, context)?;
    if state_kind(&state, context)? != KIND_ELEMENT {
        return Err(type_error(format!(
            "{who} expects an element's attributes map"
        )));
    }
    Ok(element)
}

/// The attribute-state names in realm key order (non-string keys skip —
/// the `clone_single_node` shape; the realm only ever writes string
/// names through `setAttribute` — ASCII-lowercased, the D120 rule).
fn attr_keys(state: &boa_engine::JsObject, context: &mut Context) -> JsResult<Vec<JsString>> {
    let attrs = state_attrs(state, context)?;
    let mut names = Vec::new();
    for key in attrs.own_property_keys(context)? {
        if let boa_engine::property::PropertyKey::String(text) = key {
            names.push(text);
        }
    }
    Ok(names)
}

/// Reads one attribute value as a string, failing closed on a tampered
/// non-string (the D56 tamper class — the `getAttribute` gate shape).
fn attr_value_text(
    state: &boa_engine::JsObject,
    name: &JsString,
    context: &mut Context,
) -> JsResult<String> {
    let attrs = state_attrs(state, context)?;
    let value = attrs.get(name.clone(), context)?;
    if !value.is_string() {
        return Err(type_error("the attribute value is malformed"));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// Builds one `Attr` node v0: the hidden marker, element back-reference,
/// and name, with `nodeType` 2 and the `name`/`value`/`textContent`/
/// `ownerElement`/`parentNode` accessors. `value`/`textContent` read the
/// attribute state live and write back through it (the probe-measured
/// reflection); the shape reads fail closed on a tampered value.
fn build_attr_node(
    context: &mut Context,
    element: JsObject,
    name: JsString,
    value: String,
) -> JsResult<JsObject> {
    let name_get = native_function(context, "name", attr_name_get_shim);
    let value_get = native_function(context, "value", attr_value_get_shim);
    let value_set = native_function(context, "value", attr_value_set_shim);
    let text_content_get = native_function(context, "textContent", attr_text_content_get_shim);
    let text_content_set = native_function(context, "textContent", attr_text_content_set_shim);
    let owner_element_get = native_function(context, "ownerElement", attr_owner_element_get_shim);
    let parent_node_get = native_function(context, "parentNode", attr_parent_node_get_shim);
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(
            JsString::from(ATTR_MARKER),
            JsValue::from(true),
            Attribute::all(),
        )
        .property(
            JsString::from(ATTR_ELEMENT_PROPERTY),
            element.clone(),
            Attribute::all(),
        )
        .property(
            JsString::from(ATTR_NAME_PROPERTY),
            name.clone(),
            Attribute::all(),
        )
        .property(JsString::from("nodeType"), 2u32, Attribute::all())
        .accessor(
            JsString::from("name"),
            Some(name_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("value"),
            Some(value_get),
            Some(value_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("textContent"),
            Some(text_content_get),
            Some(text_content_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("ownerElement"),
            Some(owner_element_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("parentNode"),
            Some(parent_node_get),
            None,
            Attribute::all(),
        );
    let node = initializer.build();
    node.set(
        JsString::from(ATTR_VALUE_SNAPSHOT_PROPERTY),
        JsValue::from(JsString::from(value)),
        true,
        context,
    )?;
    Ok(node)
}

/// Resolves the Attr node a `value`/`textContent` accessor was invoked
/// on: the hidden marker + element back-reference + name are the
/// identity; a foreign or malformed receiver fails closed (the D56/D76
/// receiver-marker discipline).
fn require_attr_node(
    this: &JsValue,
    who: &str,
    context: &mut Context,
) -> JsResult<(JsObject, JsString)> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without an attribute")))?;
    let marker = object.get(JsString::from(ATTR_MARKER), context)?;
    if marker.is_undefined() || !marker.as_boolean().unwrap_or(false) {
        return Err(type_error(format!(
            "{who} was called on an object that is not an attribute"
        )));
    }
    let element_value = object.get(JsString::from(ATTR_ELEMENT_PROPERTY), context)?;
    let element = element_value
        .as_object()
        .ok_or_else(|| type_error(format!("{who} carries a malformed element back-reference")))?;
    let state = node_state(&element, context)?;
    if state_kind(&state, context)? != KIND_ELEMENT {
        return Err(type_error(format!("{who} expects an element's attribute")));
    }
    let name_value = object.get(JsString::from(ATTR_NAME_PROPERTY), context)?;
    let name = name_value
        .as_string()
        .ok_or_else(|| type_error(format!("{who} carries a malformed attribute name")))?;
    Ok((element, name))
}

/// The `attr.name` getter: the attribute key (stable — the probe-measured
/// browser shape reads it read-only; the realm keeps it a getter).
fn attr_name_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_element, name) = require_attr_node(this, "name", context)?;
    Ok(JsValue::from(name))
}

/// The `attr.value` getter: the attribute state's current value (live —
/// the attr is a view of the attribute), falling back to the build-time
/// snapshot when the name is absent (the removed-Attr shape); a tampered
/// present value fails closed (the D56 tamper class).
fn attr_value_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (element, name) = require_attr_node(this, "value", context)?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    let value = attrs.get(name.clone(), context)?;
    if value.is_undefined() {
        let snapshot = this
            .as_object()
            .and_then(|object| {
                object
                    .get(JsString::from(ATTR_VALUE_SNAPSHOT_PROPERTY), context)
                    .ok()
            })
            .and_then(|value| value.as_string())
            .ok_or_else(|| type_error("the attribute carries a malformed value snapshot"))?;
        return Ok(JsValue::from(snapshot));
    }
    let text = attr_value_text(&state, &name, context)?;
    Ok(JsValue::from(JsString::from(text)))
}

/// The `attr.value` setter: writes the value back to the attribute state
/// under the attr's name (the probe-measured reflection). Fail-closed on
/// a non-string (the D58/D90 posture — the browser coercion recorded).
fn attr_value_set_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (element, name) = require_attr_node(this, "value", context)?;
    let text = require_string(args.get_or_undefined(0), "value")?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    attrs.set(
        name.clone(),
        JsValue::from(JsString::from(text.clone())),
        true,
        context,
    )?;
    if let Some(object) = this.as_object() {
        object.set(
            JsString::from(ATTR_VALUE_SNAPSHOT_PROPERTY),
            JsValue::from(JsString::from(text)),
            true,
            context,
        )?;
    }
    Ok(JsValue::undefined())
}

/// The `attr.textContent` getter: the attribute value (the browser shape
/// aliases it to `value`).
fn attr_text_content_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    attr_value_get_shim(this, _args, context)
}

/// The `attr.textContent` setter: writes the value back (the browser
/// shape aliases it to `value`).
fn attr_text_content_set_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    attr_value_set_shim(this, args, context)
}

/// The `attr.ownerElement` getter: the element the attribute belongs to
/// (the probe-measured browser shape).
fn attr_owner_element_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (element, _name) = require_attr_node(this, "ownerElement", context)?;
    Ok(JsValue::from(element))
}

/// The `attr.parentNode` getter: `null` (the probe-measured browser
/// shape — an attribute carries no parent link).
fn attr_parent_node_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_element, _name) = require_attr_node(this, "parentNode", context)?;
    Ok(JsValue::null())
}

/// The `map.item(index)` method: the Attr node at the index or `null`
/// out of range (the probe-measured browser shape). The index gate is
/// the D78 shape (a number; fractional values truncate toward zero; a
/// non-number fails closed — the browser's ToNumber recorded).
fn map_item_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let element = require_attr_map_element(this, "item", context)?;
    let index_value = args.get_or_undefined(0);
    if !index_value.is_number() {
        return Err(type_error("item expects a number"));
    }
    let index = index_value.as_number().unwrap_or(f64::NAN);
    if !index.is_finite() || index < 0.0 {
        return Ok(JsValue::null());
    }
    let state = node_state(&element, context)?;
    let names = attr_keys(&state, context)?;
    let index = index.trunc() as usize;
    match names.get(index) {
        Some(name) => {
            let text = attr_value_text(&state, name, context)?;
            Ok(JsValue::from(build_attr_node(
                context,
                element,
                name.clone(),
                text,
            )?))
        }
        None => Ok(JsValue::null()),
    }
}

/// The `map.getNamedItem(name)` method: the Attr node or `null` on a
/// missing name (the probe-measured browser shape). Fail-closed on a
/// non-string name (the D90 string gate — the browser's ToString
/// recorded) or a tampered value.
fn map_get_named_item_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_attr_map_element(this, "getNamedItem", context)?;
    let name = require_string(args.get_or_undefined(0), "getNamedItem")?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    let name_js = attribute_name_key(&name);
    let value = attrs.get(name_js.clone(), context)?;
    if value.is_undefined() {
        return Ok(JsValue::null());
    }
    let text = attr_value_text(&state, &name_js, context)?;
    Ok(JsValue::from(build_attr_node(
        context, element, name_js, text,
    )?))
}

/// The `map.removeNamedItem(name)` method: drops the attribute and
/// returns the removed Attr node (the probe-measured browser shape). A
/// missing name fails closed with a plain error (the D76 taxonomy
/// posture — the browser's NotFoundError recorded).
fn map_remove_named_item_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_attr_map_element(this, "removeNamedItem", context)?;
    let name = require_string(args.get_or_undefined(0), "removeNamedItem")?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    let name_js = attribute_name_key(&name);
    let value = attrs.get(name_js.clone(), context)?;
    if value.is_undefined() {
        return Err(type_error(format!(
            "removeNamedItem: no attribute named '{name}'"
        )));
    }
    let text = attr_value_text(&state, &name_js, context)?;
    let removed = build_attr_node(context, element, name_js.clone(), text)?;
    attrs.delete_property_or_throw(name_js, context)?;
    Ok(JsValue::from(removed))
}

/// The `map.setNamedItem(attr)` method: applies the Attr's name/value to
/// the element's attribute state and returns the previous Attr node or
/// `null` (the probe-measured browser shape). The argument must be
/// Attr-shaped; a non-Attr fails closed (the D56 receiver discipline —
/// the browser's TypeError shape recorded).
fn map_set_named_item_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_attr_map_element(this, "setNamedItem", context)?;
    let arg = args.get_or_undefined(0);
    let object = arg
        .as_object()
        .ok_or_else(|| type_error("setNamedItem expects an attribute"))?;
    let marker = object.get(JsString::from(ATTR_MARKER), context)?;
    if marker.is_undefined() || !marker.as_boolean().unwrap_or(false) {
        return Err(type_error("setNamedItem expects an attribute"));
    }
    let name_value = object.get(JsString::from(ATTR_NAME_PROPERTY), context)?;
    let name = name_value
        .as_string()
        .ok_or_else(|| type_error("the attribute carries a malformed name"))?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    // The previous value at the name (if any) rides back as an Attr node.
    let previous = attrs.get(name.clone(), context)?;
    let previous_node = if previous.is_undefined() {
        JsValue::null()
    } else {
        let text = attr_value_text(&state, &name, context)?;
        JsValue::from(build_attr_node(context, element, name.clone(), text)?)
    };
    // The applied value is the Attr's own current value, read through
    // its owner's state (the probe shape: setNamedItem applies the Attr's
    // value, not the receiving element's).
    let owner = object
        .get(JsString::from(ATTR_ELEMENT_PROPERTY), context)?
        .as_object()
        .ok_or_else(|| type_error("the attribute carries a malformed element"))?;
    let owner_state = node_state(&owner, context)?;
    if state_kind(&owner_state, context)? != KIND_ELEMENT {
        return Err(type_error("setNamedItem expects an element's attribute"));
    }
    let applied = attr_value_text(&owner_state, &name, context)?;
    attrs.set(name, JsValue::from(JsString::from(applied)), true, context)?;
    Ok(previous_node)
}

/// The `map.length` getter: the live attribute count (the probe-measured
/// browser liveness).
fn map_length_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_attr_map_element(this, "length", context)?;
    let state = node_state(&element, context)?;
    let names = attr_keys(&state, context)?;
    Ok(JsValue::from(names.len() as u32))
}

#[cfg(test)]
mod tests {
    use crate::{JsEngine, ScriptError, engine::ScriptValue};

    #[test]
    fn should_read_the_attribute_names_in_insertion_order_as_a_static_array() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('id', 'x'); \
                     el.setAttribute('class', 'box'); \
                     el.setAttribute('data-k', 'v'); \
                     var names = el.getAttributeNames().join(','); \
                     el.removeAttribute('id'); \
                     el.setAttribute('id', 'back'); \
                     names + '|' + el.getAttributeNames().join(',') + '|' \
                         + document.createElement('div').getAttributeNames().length"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("id,class,data-k|class,data-k,id|0".to_owned()),
            "getAttributeNames reads the realm key order; a re-added name moves to the end"
        );
    }

    #[test]
    fn should_read_the_attributes_map_as_a_live_identity_stable_view() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('a', '1'); \
                     el.setAttribute('b', '2'); \
                     var map = el.attributes; \
                     var stable = (map === el.attributes); \
                     var len0 = map.length; \
                     el.setAttribute('c', '3'); \
                     var len1 = map.length; \
                     el.removeAttribute('b'); \
                     var i0 = map.item(0).name + map.item(0).value; \
                     var i1 = map.item(1).name + map.item(1).value; \
                     stable + ',' + len0 + ',' + len1 + ',' + map.length + ',' \
                         + i0 + ',' + i1 + ',' + (map.item(9) === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,2,3,2,a1,c3,true".to_owned()),
            "the map is one stable object per element and reads the attribute state live"
        );
    }

    #[test]
    fn should_read_get_named_item_as_an_attr_or_null_on_a_missing_name() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('x', 'y'); \
                     var a = el.attributes.getNamedItem('x'); \
                     a.name + ',' + a.value + ',' \
                         + (el.attributes.getNamedItem('nope') === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("x,y,true".to_owned()),
            "getNamedItem reads the Attr node or null on a missing name"
        );
    }

    #[test]
    fn should_return_the_removed_attribute_when_remove_named_item_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('x', 'y'); \
                     var removed = el.attributes.removeNamedItem('x'); \
                     removed.name + ',' + removed.value + ',' + removed.nodeType + ',' \
                         + el.hasAttribute('x') + ',' + (el.attributes.length === 0)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("x,y,2,false,true".to_owned()),
            "removeNamedItem drops the attribute and returns the removed Attr node"
        );
    }

    #[test]
    fn should_fail_closed_when_remove_named_item_runs_on_a_missing_name() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var el = document.createElement('div'); \
                 el.attributes.removeNamedItem('nope');",
            )
            .expect_err("a missing name fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_set_named_item_and_return_the_previous_attribute_or_null() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var q = document.createElement('q'); \
                     q.setAttribute('cls', 'Q'); \
                     var attr = q.attributes.getNamedItem('cls'); \
                     var prev0 = el.attributes.setNamedItem(attr); \
                     var applied = el.getAttribute('cls'); \
                     var prev1 = el.attributes.setNamedItem(attr); \
                     var now = el.getAttribute('cls'); \
                     String(prev0) + ',' + applied + ',' + prev1.name + ',' + prev1.value + ',' + now"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("null,Q,cls,Q,Q".to_owned()),
            "setNamedItem applies the Attr's name/value and returns the previous Attr or null"
        );
    }

    #[test]
    fn should_read_and_write_the_attribute_value_through_the_attr_node() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('id', 'one'); \
                     var a = el.attributes.getNamedItem('id'); \
                     a.value = 'two'; \
                     var r1 = el.getAttribute('id') + ',' + a.value + ',' + a.textContent; \
                     a.textContent = 'three'; \
                     r1 + ',' + el.getAttribute('id') + ',' + a.nodeType + ',' + a.name + ',' \
                         + (a.ownerElement === el) + ',' + (a.parentNode === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("two,two,two,three,2,id,true,true".to_owned()),
            "the Attr value/textContent write back to the attribute; the node reads its shape"
        );
    }

    #[test]
    fn should_fail_closed_on_a_borrowed_map_method_or_a_tampered_back_reference() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let sources = [
            "var el = document.createElement('div'); \
             var f = el.attributes.item; \
             f(0);",
            "var el = document.createElement('div'); \
             var g = el.attributes.getNamedItem; \
             g('x');",
            "var el = document.createElement('div'); \
             el.attributes.__rowser_script_attributes_element = 42; \
             el.attributes.item(0);",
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
    fn should_not_expose_the_attribute_surfaces_on_text_nodes_or_documents() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var t = document.createTextNode('x'); \
                     typeof t.attributes + ',' + typeof t.getAttributeNames + ',' \
                         + typeof document.attributes + ',' + typeof document.getAttributeNames"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("undefined,undefined,undefined,undefined".to_owned()),
            "the attribute-name + map surfaces are element-only (the D108 posture)"
        );
    }

    #[test]
    fn should_carry_attributes_on_a_shallow_clone() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var a = document.createElement('a'); \
                     a.setAttribute('id', 'x1'); \
                     var c = a.cloneNode(false); \
                     c.attributes.length + ',' + c.attributes.item(0).name + ',' \
                         + c.attributes.item(0).value + ',' + (c.attributes === a.attributes)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("1,id,x1,false".to_owned()),
            "a shallow clone carries the attributes with a fresh map (the D78/D102 identity posture)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_attribute_state_is_tampered_away() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let sources = [
            "var el = document.createElement('div'); \
             el.setAttribute('id', 'x'); \
             el.__rowser_script_dom.attrs.id = 42; \
             el.attributes.getNamedItem('id').value;",
            "var el = document.createElement('div'); \
             el.setAttribute('id', 'x'); \
             el.__rowser_script_dom.attrs.id = 42; \
             el.getAttributeNames();",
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
    fn should_match_the_named_node_map_lookup_case_insensitively() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('zz', 'z'); \
                     el.setAttribute('qq', 'q'); \
                     var a = el.attributes.getNamedItem('ZZ'); \
                     var rm = el.attributes.removeNamedItem('QQ'); \
                     a.name + ',' + a.value + ',' + rm.name + ',' + el.hasAttribute('qq')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("zz,z,qq,false".to_owned()),
            "getNamedItem and removeNamedItem match the stored names case-insensitively and \
             the returned Attrs carry the stored name (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_keep_the_set_named_item_round_trip_over_the_lowercased_names() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('AbC', '1'); \
                     var attr = el.attributes.getNamedItem('ABC'); \
                     var prev = el.attributes.setNamedItem(attr); \
                     (prev === null) + ',' + attr.name + ',' \
                         + el.getAttributeNames().join(',') + ',' + el.getAttribute('abc')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("false,abc,abc,1".to_owned()),
            "the round trip rides the lowercased name: set stores abc, the case-insensitive \
             getNamedItem finds it, and setNamedItem re-applies the Attr's stored name (the \
             probe-measured shape)"
        );
    }
}
