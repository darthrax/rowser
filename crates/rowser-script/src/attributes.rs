//! The attribute-name + attribute-node surface (the D105 recorded
//! refinement list's `getAttributeNames`/`attributes` item — leg 102,
//! D110). Since D120 the lookups ride the HTML attribute-name rule —
//! `getNamedItem`/`removeNamedItem` ASCII-lowercase the given name before
//! the state read (the D120 rule; `setNamedItem` stores under the Attr's
//! construction-lowercased name — the Attr nodes build from the stored
//! keys). Since D121 the document surface carries the `createAttribute`
//! producer (the `crate::dom` shim) — it builds detached Attr nodes (no
//! owner; the value rides its own snapshot) that `setNamedItem` applies
//! and attaches to the receiver (the probe-measured browser shape).
//!
//! `element.getAttributeNames()` reads the static name list in realm key
//! order (the D83 recorded iteration posture); `element.attributes` reads
//! one stable NamedNodeMap v0 object per element (the D78 classList / D102
//! style identity discipline, cached under [`ATTRIBUTES_PROPERTY`]) that
//! reads the reflected attribute state **live** — `length`, `item`,
//! `getNamedItem`, `setNamedItem`, `removeNamedItem` all resolve through
//! the state at call time (the probe-measured browser liveness). The
//! `Attr` node v0 shape carries `nodeType` 2 + `name`/`value`/
//! `textContent`/`ownerElement`/`parentNode`; the attached shape's
//! `value`/`textContent` write back to the attribute state (the
//! probe-measured reflection) and the detached shape's value rides its
//! own snapshot (no owner state — the `document.createAttribute`
//! producer, D121).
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

/// The Attr node's hidden detached flag: the `document.createAttribute`
/// producer builds Attrs without an owner (the D121 slice — the
/// probe-measured browser shape: `ownerElement`/`parentNode` read null
/// until the Attr is applied through `setNamedItem`, which attaches it).
/// A tampered non-boolean flag reads as not-detached (the D56 class —
/// the attached path then fails closed on the missing back-reference).
const ATTR_DETACHED_PROPERTY: &str = "__rowser_script_attr_detached";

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

/// Builds one `Attr` node: the hidden marker, the owner back-reference
/// (the attached shape) or the detached flag (the
/// `document.createAttribute` producer — the D121 slice), and the name,
/// with `nodeType` 2 and the `name`/`value`/`textContent`/
/// `ownerElement`/`parentNode` accessors. The attached shape's
/// `value`/`textContent` read the attribute state live and write back
/// through it (the probe-measured reflection); the detached shape's
/// value rides its own snapshot (no owner state). The shape reads fail
/// closed on a tampered value.
fn build_attr_node_with(
    context: &mut Context,
    name: JsString,
    value: String,
    element: Option<JsObject>,
) -> JsResult<JsObject> {
    let name_get = native_function(context, "name", attr_name_get_shim);
    let value_get = native_function(context, "value", attr_value_get_shim);
    let value_set = native_function(context, "value", attr_value_set_shim);
    let text_content_get = native_function(context, "textContent", attr_text_content_get_shim);
    let text_content_set = native_function(context, "textContent", attr_text_content_set_shim);
    let owner_element_get = native_function(context, "ownerElement", attr_owner_element_get_shim);
    let parent_node_get = native_function(context, "parentNode", attr_parent_node_get_shim);
    let mut initializer = ObjectInitializer::new(context);
    initializer.property(
        JsString::from(ATTR_MARKER),
        JsValue::from(true),
        Attribute::all(),
    );
    match &element {
        Some(element) => {
            initializer.property(
                JsString::from(ATTR_ELEMENT_PROPERTY),
                element.clone(),
                Attribute::all(),
            );
        }
        None => {
            initializer.property(
                JsString::from(ATTR_DETACHED_PROPERTY),
                JsValue::from(true),
                Attribute::all(),
            );
        }
    }
    initializer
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

/// Builds one attached `Attr` node (the map-read shape — the element
/// back-reference rides).
fn build_attr_node(
    context: &mut Context,
    element: JsObject,
    name: JsString,
    value: String,
) -> JsResult<JsObject> {
    build_attr_node_with(context, name, value, Some(element))
}

/// Builds one detached `Attr` node (the `document.createAttribute`
/// producer — the D121 slice): no element back-reference, the detached
/// flag rides, and the value reads/writes its own snapshot (the
/// probe-measured browser shape — `ownerElement`/`parentNode` read null
/// until the Attr is applied through `setNamedItem`, which attaches it).
pub(crate) fn build_detached_attr_node(
    context: &mut Context,
    name: JsString,
    value: String,
) -> JsResult<JsObject> {
    build_attr_node_with(context, name, value, None)
}

/// Resolves an Attr-shaped object's identity: the hidden marker gates the
/// shape; then either the detached flag (the `document.createAttribute`
/// producer — no owner, the value rides its own snapshot) or the element
/// back-reference (the map-read shape — the back-reference must be
/// element-shaped DOM state). A foreign or malformed receiver fails closed
/// (the D56/D76 receiver-marker discipline); a tampered non-boolean
/// detached flag reads as not-detached (the D56 class — the attached path
/// then fails closed on the missing back-reference).
fn attr_identity(
    object: &JsObject,
    who: &str,
    context: &mut Context,
) -> JsResult<(Option<JsObject>, JsString)> {
    let marker = object.get(JsString::from(ATTR_MARKER), context)?;
    if marker.is_undefined() || !marker.as_boolean().unwrap_or(false) {
        return Err(type_error(format!(
            "{who} was called on an object that is not an attribute"
        )));
    }
    let name_value = object.get(JsString::from(ATTR_NAME_PROPERTY), context)?;
    let name = name_value
        .as_string()
        .ok_or_else(|| type_error(format!("{who} carries a malformed attribute name")))?;
    let detached = object
        .get(JsString::from(ATTR_DETACHED_PROPERTY), context)?
        .as_boolean()
        .unwrap_or(false);
    if detached {
        return Ok((None, name));
    }
    let element_value = object.get(JsString::from(ATTR_ELEMENT_PROPERTY), context)?;
    let element = element_value
        .as_object()
        .ok_or_else(|| type_error(format!("{who} carries a malformed element back-reference")))?;
    let state = node_state(&element, context)?;
    if state_kind(&state, context)? != KIND_ELEMENT {
        return Err(type_error(format!("{who} expects an element's attribute")));
    }
    Ok((Some(element), name))
}

/// Resolves the Attr node a `value`/`textContent` accessor was invoked
/// on: the hidden marker + the owner back-reference (or the detached
/// flag) + the name are the identity; a foreign or malformed receiver
/// fails closed (the D56/D76 receiver-marker discipline — rides
/// [`attr_identity`]).
fn require_attr_node(
    this: &JsValue,
    who: &str,
    context: &mut Context,
) -> JsResult<(Option<JsObject>, JsString)> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without an attribute")))?;
    attr_identity(&object, who, context)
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
/// snapshot when the name is absent (the removed-Attr shape) or on the
/// detached shape (no owner state — D121); a tampered present value fails
/// closed (the D56 tamper class).
fn attr_value_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (element, name) = require_attr_node(this, "value", context)?;
    match element {
        None => Ok(JsValue::from(JsString::from(read_attr_snapshot_text(
            this, context,
        )?))),
        Some(element) => {
            let state = node_state(&element, context)?;
            let attrs = state_attrs(&state, context)?;
            let value = attrs.get(name.clone(), context)?;
            if value.is_undefined() {
                return Ok(JsValue::from(JsString::from(read_attr_snapshot_text(
                    this, context,
                )?)));
            }
            let text = attr_value_text(&state, &name, context)?;
            Ok(JsValue::from(JsString::from(text)))
        }
    }
}

/// Reads the Attr's own value snapshot: the detached shape's value (the
/// `document.createAttribute` producer — the value rides the node, there
/// is no owner state to read) and the removed-Attr fallback of the
/// attached shape. Fail-closed on a tampered non-string.
fn read_attr_snapshot_text(this: &JsValue, context: &mut Context) -> JsResult<String> {
    let snapshot = this
        .as_object()
        .and_then(|object| {
            object
                .get(JsString::from(ATTR_VALUE_SNAPSHOT_PROPERTY), context)
                .ok()
        })
        .and_then(|value| value.as_string())
        .ok_or_else(|| type_error("the attribute carries a malformed value snapshot"))?;
    Ok(snapshot.to_std_string_lossy())
}

/// The `attr.value` setter: writes the value back to the attribute state
/// under the attr's name (the probe-measured reflection); the detached
/// shape (D121) has no owner to write back to — the snapshot is the
/// value. Fail-closed on a non-string (the D58/D90 posture — the browser
/// coercion recorded).
fn attr_value_set_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (element, name) = require_attr_node(this, "value", context)?;
    let text = require_string(args.get_or_undefined(0), "value")?;
    if let Some(element) = element {
        let state = node_state(&element, context)?;
        let attrs = state_attrs(&state, context)?;
        attrs.set(
            name.clone(),
            JsValue::from(JsString::from(text.clone())),
            true,
            context,
        )?;
    }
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
/// (the probe-measured browser shape); `null` on the detached shape (the
/// `document.createAttribute` producer — D121).
fn attr_owner_element_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (element, _name) = require_attr_node(this, "ownerElement", context)?;
    Ok(match element {
        Some(element) => JsValue::from(element),
        None => JsValue::null(),
    })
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
/// the browser's TypeError shape recorded). The detached shape (D121 —
/// the `document.createAttribute` producer) rides its own current value
/// (the snapshot) and is attached to the receiver on application (the
/// probe-measured browser shape — `ownerElement` rides; the value
/// write-back follows the attached shape).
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
    let (owner, name) = attr_identity(&object, "setNamedItem", context)?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    // The previous value at the name (if any) rides back as an Attr node.
    let previous = attrs.get(name.clone(), context)?;
    let previous_node = if previous.is_undefined() {
        JsValue::null()
    } else {
        let text = attr_value_text(&state, &name, context)?;
        JsValue::from(build_attr_node(
            context,
            element.clone(),
            name.clone(),
            text,
        )?)
    };
    // The applied value: the detached Attr rides its own current value
    // (the snapshot — the producer shape); the attached Attr rides its
    // owner's state (the D110 shape — the cross-element divergence class).
    let applied = match &owner {
        None => read_attr_snapshot_text(&JsValue::from(object.clone()), context)?,
        Some(owner) => {
            let owner_state = node_state(owner, context)?;
            attr_value_text(&owner_state, &name, context)?
        }
    };
    attrs.set(name, JsValue::from(JsString::from(applied)), true, context)?;
    // The probe-measured shape: applying a detached Attr attaches it to
    // the receiver — `ownerElement` rides and the value write-back
    // follows the attached shape.
    if owner.is_none() {
        object.set(
            JsString::from(ATTR_ELEMENT_PROPERTY),
            JsValue::from(element),
            true,
            context,
        )?;
        object.set(
            JsString::from(ATTR_DETACHED_PROPERTY),
            JsValue::from(false),
            true,
            context,
        )?;
    }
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

    #[test]
    fn should_read_and_write_the_detached_attribute_value_without_an_owner() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var c = document.createAttribute('m'); \
                     c.value = 'x'; \
                     var r1 = c.value + ',' + c.textContent; \
                     c.textContent = 'y'; \
                     r1 + ',' + c.value + ',' + c.name + ',' + (c.ownerElement === null) + ',' \
                         + (c.parentNode === null) + ',' + c.nodeType"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("x,x,y,m,true,true,2".to_owned()),
            "the detached Attr reads and writes its own value (no owner write-back)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_detached_value_setter_receives_a_non_string() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var c = document.createAttribute('m'); \
                 c.value = 42;",
            )
            .expect_err("a non-string value fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_apply_the_created_attribute_and_attach_it_when_set_named_item_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var a = document.createAttribute('data-x'); \
                     a.value = 'v1'; \
                     var prev = el.attributes.setNamedItem(a); \
                     (prev === null) + ',' + el.getAttribute('data-x') + ',' \
                         + (a.ownerElement === el) + ',' + a.value"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("true,v1,true,v1".to_owned()),
            "setNamedItem applies the detached Attr's value and attaches it to the receiver \
             (the probe-measured browser shape)"
        );
    }

    #[test]
    fn should_write_back_through_the_attached_attr_and_return_the_previous_on_reapply() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var a = document.createAttribute('data-x'); \
                     a.value = 'v1'; \
                     el.attributes.setNamedItem(a); \
                     a.value = 'v2'; \
                     var state = el.getAttribute('data-x'); \
                     var prev = el.attributes.setNamedItem(a); \
                     state + ',' + el.getAttribute('data-x') + ',' \
                         + (prev === null ? 'null' : prev.name + ':' + prev.value)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("v2,v2,data-x:v2".to_owned()),
            "the attached Attr writes back through its owner; the re-apply returns the \
             previous Attr (the probe's D shape)"
        );
    }

    #[test]
    fn should_return_the_previous_attr_when_a_created_attribute_replaces_an_existing_name() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var a = document.createAttribute('data-x'); \
                     a.value = 'v1'; \
                     el.attributes.setNamedItem(a); \
                     var b = document.createAttribute('data-x'); \
                     b.value = 'fresh'; \
                     var prev = el.attributes.setNamedItem(b); \
                     (prev === null ? 'null' : prev.name + ':' + prev.value) + ',' \
                         + el.getAttribute('data-x') + ',' + (b.ownerElement === el)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("data-x:fresh,fresh,true".to_owned()),
            "the replace shape returns the previous Attr and applies the created value (the \
             probe's E shape); the realm's Attr is a live view of the name, so the previous \
             Attr reads the current value — the browser's replaced-value read recorded as a \
             divergence"
        );
    }

    #[test]
    fn should_apply_the_same_created_attribute_to_a_second_element_over_the_owner_value_shape() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el1 = document.createElement('div'); \
                     var el2 = document.createElement('p'); \
                     var a = document.createAttribute('d'); \
                     a.value = 'v1'; \
                     el1.attributes.setNamedItem(a); \
                     el2.attributes.setNamedItem(a); \
                     el1.getAttribute('d') + ',' + el2.getAttribute('d') + ',' \
                         + (a.ownerElement === el1)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("v1,v1,true".to_owned()),
            "the second application rides the owner-value shape (the D110/D120 cross-element \
             divergence class — the attr stays with its first receiver)"
        );
    }

    #[test]
    fn should_fail_closed_on_a_tampered_detached_or_attached_attribute() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let sources = [
            // The detached flag rides a non-boolean: the attached path needs
            // the back-reference, which a created attr lacks — fail closed.
            "var c = document.createAttribute('m'); \
             c.__rowser_script_attr_detached = 42; \
             c.value;",
            // The marker removed: not an attribute.
            "var c = document.createAttribute('m'); \
             c.__rowser_script_attr = undefined; \
             c.value;",
            // An attached attr's back-reference tampered away.
            "var el = document.createElement('div'); \
             el.setAttribute('x', 'y'); \
             var a = el.attributes.getNamedItem('x'); \
             a.__rowser_script_attr_element = 42; \
             a.value;",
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
}
