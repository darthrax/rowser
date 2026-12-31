//! The `Headers` class object v0 (docs/decisions.md D91, leg 83): the
//! WHATWG `Headers` surface over the D89 pair shape — the same typed
//! pairs the request headers ride as (the `build_pair_array` list
//! discipline), the D89 boundary gates on the write methods, the D90
//! ASCII case-insensitive lookup on the reads. The fetch init accepts a
//! `Headers` instance (the D89 recorded refinement closes) and the fetch
//! response exposes its headers as one (the D90 recorded refinement
//! closes).
//!
//! The shape follows the D56/D76 hidden-store discipline: the instance
//! carries the marker + the pair list as hidden properties, the methods
//! ride as own properties (the v0 shape — no prototype layer, the
//! XHR/classList precedent), and the iterator objects repeat the
//! discipline (marker + index + list reference + kind). The lookup rule
//! is the D90 rule: ASCII case-insensitive, first match wins, missing
//! reads `null`. The write gates are the D89 gates: the name token
//! class + the value control-character gate at the realm boundary —
//! the injection class never reaches the wire.
//!
//! Every failure stays fail-closed on the [`ScriptError`](crate::ScriptError)
//! taxonomy — nothing panics, and no vendored-engine type crosses this
//! crate's API. The recorded v0 refinements live in D91.

use boa_engine::{
    Context, JsArgs, JsObject, JsResult, JsString, JsSymbol, JsValue, NativeFunction,
    object::{FunctionObjectBuilder, ObjectInitializer, builtins::JsArray},
    property::Attribute,
};

use crate::dom::type_error;
use crate::engine::ScriptError;
use crate::fetch::{build_pair_array, check_header_pair, read_pair_array};

/// The hidden marker property on a Headers instance — the receiver gate
/// for every method (a foreign receiver is a `TypeError`, the D76/D90
/// shape). Page script could inspect or tamper with it — the v0 realm
/// has no isolation beyond the seam (the D56 recorded class).
const HEADERS_MARKER: &str = "__rowser_script_headers";

/// The hidden property on a Headers instance carrying the pair list —
/// the D89 `build_pair_array` shape (a `JsArray` of two-string pair
/// arrays), the D56 hidden-state discipline.
const HEADERS_LIST_PROPERTY: &str = "__rowser_script_headers_list";

/// The hidden marker property on a Headers iterator — the receiver gate
/// for `next` (the D76/D90 shape).
const ITERATOR_MARKER: &str = "__rowser_script_headers_iterator";

/// The iterator's read position (the hidden index — the D56 discipline).
const ITERATOR_INDEX_PROPERTY: &str = "__rowser_script_headers_iterator_index";

/// The iterator's pair-list reference (the D89 pair-array shape — the
/// reference is live; a mutation mid-iteration is recorded).
const ITERATOR_LIST_PROPERTY: &str = "__rowser_script_headers_iterator_list";

/// The iterator's kind: `"keys"`, `"values"`, or `"entries"` (the item
/// shape selector).
const ITERATOR_KIND_PROPERTY: &str = "__rowser_script_headers_iterator_kind";

/// Installs the `Headers` global into a fresh realm. Called from
/// [`JsEngine::new`](crate::JsEngine::new); fail-closed — a construction
/// failure is a [`ScriptError::Engine`].
pub(crate) fn install(context: &mut Context) -> Result<(), ScriptError> {
    let constructor = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(headers_constructor),
    )
    .name("Headers")
    .length(0)
    .constructor(true)
    .build();
    context
        .global_object()
        .set(JsString::from("Headers"), constructor, true, context)
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    Ok(())
}

/// The `Headers` constructor (D91): `new Headers([init])` — the init is
/// the D89 `HeadersInit` shapes plus the Headers-instance copy form
/// (undefined/null → empty; the D89 reader gates every shape). The
/// instance rides the D56 hidden-state discipline: the marker + the
/// pair list as hidden properties, the methods as own properties (the
/// v0 shape — no prototype layer, recorded). A call without `new` is
/// the browser's `TypeError` shape (the xhr_constructor precedent).
fn headers_constructor(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    if this.is_undefined() {
        return Err(type_error(
            "Failed to construct 'Headers': please use the 'new' operator",
        ));
    }
    let init = args.get_or_undefined(0).clone();
    let pairs = if init.is_undefined() || init.is_null() {
        Vec::new()
    } else {
        crate::fetch::read_header_pairs(init, context, "the Headers constructor")?
    };
    let instance = build_headers_instance(&pairs, context)?;
    Ok(instance.into())
}

/// Builds a Headers instance over `pairs` (D91): the marker + the pair
/// list (the D89 `build_pair_array` shape) as hidden properties, the
/// nine methods as own properties (the v0 shape — no prototype layer,
/// recorded), and the `[Symbol.iterator]` protocol over the entries
/// shape. Crate-visible: the fetch settle's response surface (the D90
/// ride upgrades to the class surface) builds through it.
pub(crate) fn build_headers_instance(
    pairs: &[(String, String)],
    context: &mut Context,
) -> JsResult<JsObject> {
    let list = build_pair_array(pairs, context)?;
    let get = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(get_shim))
        .name("get")
        .length(1)
        .build();
    let set = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(set_shim))
        .name("set")
        .length(2)
        .build();
    let append =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(append_shim))
            .name("append")
            .length(2)
            .build();
    let has = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(has_shim))
        .name("has")
        .length(1)
        .build();
    let delete =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(delete_shim))
            .name("delete")
            .length(1)
            .build();
    let for_each =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(for_each_shim))
            .name("forEach")
            .length(1)
            .build();
    let keys = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(keys_shim))
        .name("keys")
        .length(0)
        .build();
    let values =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(values_shim))
            .name("values")
            .length(0)
            .build();
    let entries =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(entries_shim))
            .name("entries")
            .length(0)
            .build();
    let symbol_iterator = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(symbol_iterator_shim),
    )
    .name("[Symbol.iterator]")
    .length(0)
    .build();
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(JsString::from(HEADERS_MARKER), true, Attribute::all())
        .property(
            JsString::from(HEADERS_LIST_PROPERTY),
            list,
            Attribute::all(),
        )
        .property(JsString::from("get"), get, Attribute::all())
        .property(JsString::from("set"), set, Attribute::all())
        .property(JsString::from("append"), append, Attribute::all())
        .property(JsString::from("has"), has, Attribute::all())
        .property(JsString::from("delete"), delete, Attribute::all())
        .property(JsString::from("forEach"), for_each, Attribute::all())
        .property(JsString::from("keys"), keys, Attribute::all())
        .property(JsString::from("values"), values, Attribute::all())
        .property(JsString::from("entries"), entries, Attribute::all())
        .property(JsSymbol::iterator(), symbol_iterator, Attribute::all());
    Ok(initializer.build())
}

/// The Headers-instance conversion check (D91): `Some(pairs)` when the
/// object is a Headers instance (the marker + a well-formed list),
/// `None` when it is not (no marker). A present-but-malformed marker or
/// list fails closed (the D56 tamper class — the page could plant the
/// marker on a plain object; the conversion refuses it). Crate-visible:
/// the HeadersInit reader rides it.
pub(crate) fn read_headers_instance(
    object: &JsObject,
    context: &mut Context,
) -> JsResult<Option<Vec<(String, String)>>> {
    let marker = object.get(JsString::from(HEADERS_MARKER), context)?;
    if marker.is_undefined() {
        return Ok(None);
    }
    if marker.as_boolean() != Some(true) {
        return Err(type_error("the Headers instance is malformed"));
    }
    let list = read_header_list(object, context)?;
    Ok(Some(read_pair_array(&list, context)?))
}

/// The receiver gate (the D76/D90 foreign-receiver shape): a foreign
/// `this` is a `TypeError`. `who` names the method in the message.
fn require_headers_instance(
    this: &JsValue,
    context: &mut Context,
    who: &str,
) -> JsResult<JsObject> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} must be called on a Headers")))?;
    let marker = object.get(JsString::from(HEADERS_MARKER), context)?;
    if marker.as_boolean() != Some(true) {
        return Err(type_error(format!("{who} must be called on a Headers")));
    }
    Ok(object)
}

/// The name gate (the D90 string shape): a non-string name is a
/// `TypeError`. `who` names the method in the message.
fn require_name_string(value: JsValue, who: &str) -> JsResult<String> {
    if !value.is_string() {
        return Err(type_error(format!("{who}: the name must be a string")));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// The pair-list read (fail-closed — the D56 tamper class): a malformed
/// hidden list is a `TypeError`.
fn read_header_list(instance: &JsObject, context: &mut Context) -> JsResult<JsArray> {
    let value = instance.get(JsString::from(HEADERS_LIST_PROPERTY), context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the Headers pair list is malformed"))?;
    JsArray::from_object(object).map_err(|_| type_error("the Headers pair list is malformed"))
}

/// Appends one `[name, value]` pair to the list (the D89 pair shape).
fn push_pair(list: &JsArray, name: &str, value: &str, context: &mut Context) -> JsResult<()> {
    let pair = JsArray::new(context)?;
    pair.push(JsString::from(name), context)?;
    pair.push(JsString::from(value), context)?;
    list.push(JsObject::from(pair), context)?;
    Ok(())
}

/// Removes every pair whose name case-insensitively matches `name`, in
/// place (the splice-descending shape — the list object's identity
/// rides, so a live iterator reference stays paired).
fn remove_matching_pairs(list: &JsArray, name: &str, context: &mut Context) -> JsResult<()> {
    let pairs = read_pair_array(list, context)?;
    let mut matches = Vec::new();
    for (index, (header_name, _)) in pairs.iter().enumerate() {
        if header_name.eq_ignore_ascii_case(name) {
            matches.push(index);
        }
    }
    for index in matches.into_iter().rev() {
        list.splice(index as u32, Some(1), &[], context)?;
    }
    Ok(())
}

/// The `headers.get(name)` method (D91): the ASCII case-insensitive
/// first-match lookup (the D90 rule) — a missing name reads `null`. No
/// name gate on the read (the browser's lookup shape — an invalid name
/// simply matches nothing).
fn get_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_headers_instance(this, context, "Headers.get")?;
    let name = require_name_string(args.get_or_undefined(0).clone(), "Headers.get")?;
    let list = read_header_list(&instance, context)?;
    for (header_name, value) in read_pair_array(&list, context)? {
        if header_name.eq_ignore_ascii_case(&name) {
            return Ok(JsValue::from(JsString::from(value)));
        }
    }
    Ok(JsValue::null())
}

/// The `headers.set(name, value)` method (D91): replaces every
/// case-insensitive name match with the new pair appended at the end
/// (the WHATWG set shape); the D89 gates ride at the boundary.
fn set_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_headers_instance(this, context, "Headers.set")?;
    let name = require_name_string(args.get_or_undefined(0).clone(), "Headers.set")?;
    let value = match args.get_or_undefined(1).clone() {
        value if value.is_string() => value
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default(),
        _ => {
            return Err(type_error("Headers.set: the value must be a string"));
        }
    };
    check_header_pair(&name, &value, "Headers.set")?;
    let list = read_header_list(&instance, context)?;
    remove_matching_pairs(&list, &name, context)?;
    push_pair(&list, &name, &value, context)?;
    Ok(JsValue::undefined())
}

/// The `headers.append(name, value)` method (D91): adds a pair — the
/// D89 posture stands, duplicates ride as separate entries.
fn append_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_headers_instance(this, context, "Headers.append")?;
    let name = require_name_string(args.get_or_undefined(0).clone(), "Headers.append")?;
    let value = match args.get_or_undefined(1).clone() {
        value if value.is_string() => value
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default(),
        _ => {
            return Err(type_error("Headers.append: the value must be a string"));
        }
    };
    check_header_pair(&name, &value, "Headers.append")?;
    let list = read_header_list(&instance, context)?;
    push_pair(&list, &name, &value, context)?;
    Ok(JsValue::undefined())
}

/// The `headers.has(name)` method (D91): the ASCII case-insensitive
/// presence check — a boolean, never a throw on a missing name.
fn has_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_headers_instance(this, context, "Headers.has")?;
    let name = require_name_string(args.get_or_undefined(0).clone(), "Headers.has")?;
    let list = read_header_list(&instance, context)?;
    let found = read_pair_array(&list, context)?
        .iter()
        .any(|(header_name, _)| header_name.eq_ignore_ascii_case(&name));
    Ok(JsValue::from(found))
}

/// The `headers.delete(name)` method (D91): removes every
/// case-insensitive name match; the return is `undefined` (the
/// browser's shape).
fn delete_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_headers_instance(this, context, "Headers.delete")?;
    let name = require_name_string(args.get_or_undefined(0).clone(), "Headers.delete")?;
    let list = read_header_list(&instance, context)?;
    remove_matching_pairs(&list, &name, context)?;
    Ok(JsValue::undefined())
}

/// The `headers.forEach(callback[, thisArg])` method (D91): the
/// callback runs per pair as `(value, name, headers)` in list order —
/// the list is read once at call time (a mutation mid-iteration cannot
/// reshape the running pass — recorded).
fn for_each_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_headers_instance(this, context, "Headers.forEach")?;
    let callback = args
        .get_or_undefined(0)
        .clone()
        .as_callable()
        .ok_or_else(|| type_error("Headers.forEach: the callback must be a function"))?;
    let this_arg = args.get_or_undefined(1).clone();
    let list = read_header_list(&instance, context)?;
    let pairs = read_pair_array(&list, context)?;
    for (name, value) in pairs {
        callback.call(
            &this_arg,
            &[
                JsValue::from(JsString::from(value)),
                JsValue::from(JsString::from(name)),
                instance.clone().into(),
            ],
            context,
        )?;
    }
    Ok(JsValue::undefined())
}

/// The `headers.keys()` method (D91): an iterator over the header
/// names in list order.
fn keys_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_headers_instance(this, context, "Headers.keys")?;
    let list = read_header_list(&instance, context)?;
    Ok(build_iterator(&list, "keys", context)?.into())
}

/// The `headers.values()` method (D91): an iterator over the header
/// values in list order.
fn values_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_headers_instance(this, context, "Headers.values")?;
    let list = read_header_list(&instance, context)?;
    Ok(build_iterator(&list, "values", context)?.into())
}

/// The `headers.entries()` method (D91): an iterator over the
/// `[name, value]` pairs in list order.
fn entries_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_headers_instance(this, context, "Headers.entries")?;
    let list = read_header_list(&instance, context)?;
    Ok(build_iterator(&list, "entries", context)?.into())
}

/// The `[Symbol.iterator]` method (D91): the for-of protocol over the
/// entries shape — the browser's `for (const [name, value] of headers)`
/// shape.
fn symbol_iterator_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let instance = require_headers_instance(this, context, "Headers[Symbol.iterator]")?;
    let list = read_header_list(&instance, context)?;
    Ok(build_iterator(&list, "entries", context)?.into())
}

/// Builds one iterator object (D91): the hidden marker + index + list
/// reference + kind (the D56 discipline) and the `next` method as an
/// own property (the v0 shape).
fn build_iterator(list: &JsArray, kind: &str, context: &mut Context) -> JsResult<JsObject> {
    let next = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(iterator_next_shim),
    )
    .name("next")
    .length(0)
    .build();
    let iterator = ObjectInitializer::new(context)
        .property(JsString::from(ITERATOR_MARKER), true, Attribute::all())
        .property(
            JsString::from(ITERATOR_INDEX_PROPERTY),
            0u32,
            Attribute::all(),
        )
        .property(
            JsString::from(ITERATOR_LIST_PROPERTY),
            JsObject::from(list.clone()),
            Attribute::all(),
        )
        .property(
            JsString::from(ITERATOR_KIND_PROPERTY),
            JsString::from(kind),
            Attribute::all(),
        )
        .property(JsString::from("next"), next, Attribute::all())
        .build();
    Ok(iterator)
}

/// The iterator's `next()` method (D91): `{ value, done }` over the
/// list — the kind selects the item shape (keys → the name, values →
/// the value, entries → the `[name, value]` pair). The exhausted
/// iterator reads `{ value: undefined, done: true }`. Fail-closed on a
/// foreign receiver or a tampered field (the D56 class).
fn iterator_next_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let iterator = this
        .as_object()
        .ok_or_else(|| type_error("the Headers iterator's next must be called on an iterator"))?;
    let marker = iterator.get(JsString::from(ITERATOR_MARKER), context)?;
    if marker.as_boolean() != Some(true) {
        return Err(type_error(
            "the Headers iterator's next must be called on an iterator",
        ));
    }
    let index = read_iterator_index(&iterator, context)?;
    let kind = iterator
        .get(JsString::from(ITERATOR_KIND_PROPERTY), context)
        .and_then(|value| {
            if value.is_string() {
                Ok(value
                    .as_string()
                    .map(|text| text.to_std_string_lossy())
                    .unwrap_or_default())
            } else {
                Err(type_error("the Headers iterator's kind is malformed"))
            }
        })?;
    let list_value = iterator
        .get(JsString::from(ITERATOR_LIST_PROPERTY), context)
        .map_err(|_| type_error("the Headers iterator's list is malformed"))?;
    let list_object = list_value
        .as_object()
        .ok_or_else(|| type_error("the Headers iterator's list is malformed"))?;
    let list = JsArray::from_object(list_object)
        .map_err(|_| type_error("the Headers iterator's list is malformed"))?;
    let length = list.length(context)?;
    if u64::from(index) >= length {
        return build_iteration_result(&JsValue::undefined(), true, context);
    }
    let pair_value = list.at(index as i64, context)?;
    let pair_object = pair_value
        .as_object()
        .ok_or_else(|| type_error("the header pair is malformed"))?;
    let pair = JsArray::from_object(pair_object.clone())
        .map_err(|_| type_error("the header pair is malformed"))?;
    if pair.length(context)? != 2 {
        return Err(type_error("the header pair must hold exactly two strings"));
    }
    let name = pair_string_at(&pair, 0, context)?;
    let value = pair_string_at(&pair, 1, context)?;
    let item = match kind.as_str() {
        "keys" => JsValue::from(JsString::from(name)),
        "values" => JsValue::from(JsString::from(value)),
        "entries" => pair_object.into(),
        _ => return Err(type_error("the Headers iterator's kind is malformed")),
    };
    iterator.set(
        JsString::from(ITERATOR_INDEX_PROPERTY),
        JsValue::from(index + 1),
        true,
        context,
    )?;
    build_iteration_result(&item, false, context)
}

/// The iterator's hidden index as a [`u32`] (the D56 tamper class —
/// a malformed index fails closed).
fn read_iterator_index(iterator: &JsObject, context: &mut Context) -> JsResult<u32> {
    let value = iterator
        .get(JsString::from(ITERATOR_INDEX_PROPERTY), context)?
        .to_number(context)?;
    if !value.is_finite() || value < 0.0 {
        return Err(type_error("the Headers iterator's index is malformed"));
    }
    u32::try_from(value as u64).map_err(|_| type_error("the Headers iterator's index is malformed"))
}

/// One pair member as an owned string. Fail-closed on a non-string
/// (the D56 class — the lists are host-written).
fn pair_string_at(array: &JsArray, index: i64, context: &mut Context) -> JsResult<String> {
    let value = array.at(index, context)?;
    if !value.is_string() {
        return Err(type_error("the header pair must hold exactly two strings"));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// Builds one `{ value, done }` iteration result (the iterator-
/// protocol shape).
fn build_iteration_result(value: &JsValue, done: bool, context: &mut Context) -> JsResult<JsValue> {
    let result = ObjectInitializer::new(context)
        .property(JsString::from("value"), value.clone(), Attribute::all())
        .property(JsString::from("done"), done, Attribute::all())
        .build();
    Ok(result.into())
}

#[cfg(test)]
mod tests {
    use crate::engine::{JsEngine, ScriptError, ScriptValue};

    #[test]
    fn should_build_an_empty_headers_when_constructed_without_init() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h = new Headers(); \
                 window.__count = 0; \
                 h.forEach(function () { window.__count += 1; }); \
                 window.__get = h.get('x');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__count").expect("valid source"),
            ScriptValue::Number(0.0),
            "an empty Headers iterates zero pairs"
        );
        assert_eq!(
            engine.evaluate("window.__get").expect("valid source"),
            ScriptValue::Null,
            "a missing name reads null (the D90 shape)"
        );
    }

    #[test]
    fn should_copy_the_record_init_shape_case_insensitively() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h = new Headers({ 'X-A': '1', 'x-b': '2' }); \
                 window.__a = h.get('x-a'); \
                 window.__b = h.get('X-B');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__a").expect("valid source"),
            ScriptValue::String("1".to_owned()),
            "the lookup is ASCII case-insensitive (the D90 rule)"
        );
        assert_eq!(
            engine.evaluate("window.__b").expect("valid source"),
            ScriptValue::String("2".to_owned())
        );
    }

    #[test]
    fn should_copy_the_array_init_shape_in_order() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h = new Headers([['a', '1'], ['b', '2']]); \
                 var out = []; \
                 h.forEach(function (value, name) { out.push(name + '=' + value); }); \
                 window.__order = out.join(',');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__order").expect("valid source"),
            ScriptValue::String("a=1,b=2".to_owned()),
            "the array shape rides in list order"
        );
    }

    #[test]
    fn should_copy_a_headers_instance_init_independently() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h1 = new Headers({ 'a': '1' }); \
                 var h2 = new Headers(h1); \
                 h2.append('b', '2'); \
                 window.__v = h2.get('a'); \
                 window.__h1 = h1.has('b');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__v").expect("valid source"),
            ScriptValue::String("1".to_owned()),
            "the copy constructor copies the pairs"
        );
        assert_eq!(
            engine.evaluate("window.__h1").expect("valid source"),
            ScriptValue::Boolean(false),
            "the copy is an independent list (the later append does not ride back)"
        );
    }

    #[test]
    fn should_fail_closed_on_a_malformed_constructor_init() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "new Headers(42);",
            "new Headers('x');",
            "new Headers([['a']]);",
            "new Headers({ a: 42 });",
            "new Headers({ 'a b': '1' });",
            "new Headers({ a: '1\\r\\n' });",
        ] {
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
    fn should_fail_closed_on_the_array_of_records_init_shape() {
        // The D125 settle (the D89/D91 recorded refinement-list item):
        // the browser rejects an array-of-records init — an object member
        // throws `TypeError` ("The object must have a callable
        // @@iterator property"), a non-array member throws ("The provided
        // value cannot be converted to a sequence") — so the realm's
        // fail-closed pair gate is the aligned parity shape, not a gap.
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "new Headers([{ name: 'a', value: 'b' }]);",
            "new Headers([{ name: 'a' }]);",
            "new Headers([42]);",
            "new Headers([['a', 'b'], 42]);",
        ] {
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
    fn should_ride_the_iterable_init_shapes_as_pairs() {
        // The D126 close (the D125 recorded iterable-init candidate):
        // the browser rides a `Map`/`Set`/custom-iterator/generator/
        // entries-iterator init as pairs (the probe-measured H1/H2/H4/
        // H5/H19 shapes) — the realm's record path read them empty.
        let mut engine = JsEngine::new().expect("the engine builds");
        let shapes: [(&str, &str); 5] = [
            ("new Headers(new Map([['a', '1'], ['b', '2']]))", "a=1,b=2"),
            ("new Headers(new Set([['c', '3']]))", "c=3"),
            (
                "new Headers({ [Symbol.iterator]() { const items = [['d', '4']]; let i = 0; \
                 return { next() { return i < items.length ? { value: items[i++], done: false } \
                     : { value: undefined, done: true }; } }; } })",
                "d=4",
            ),
            ("new Headers((function* () { yield ['e', '5']; })())", "e=5"),
            ("new Headers(new Map([['f', '6']]).entries())", "f=6"),
        ];
        for (source, expected) in shapes {
            engine
                .evaluate(&format!(
                    "var h = {source}; var out = []; \
                     h.forEach(function (value, name) {{ out.push(name + '=' + value); }}); \
                     window.__list = out.join(',');"
                ))
                .unwrap_or_else(|error| panic!("{source} must ride the iterable shape: {error}"));
            assert_eq!(
                engine.evaluate("window.__list").expect("valid source"),
                ScriptValue::String(expected.to_owned()),
                "{source} rides the iterable init as pairs (the D126 shape)"
            );
        }
    }

    #[test]
    fn should_ride_an_empty_iterable_init_as_no_pairs() {
        // The empty-iteration shapes (the probe-measured H11/H20):
        // an empty `Map` and an empty generator ride as zero pairs —
        // no throw.
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in ["new Headers(new Map())", "new Headers((function* () {})())"] {
            engine
                .evaluate(&format!(
                    "var h = {source}; var out = []; \
                     h.forEach(function (value, name) {{ out.push(name + '=' + value); }}); \
                     window.__list = out.join(',');"
                ))
                .unwrap_or_else(|error| {
                    panic!("{source} must construct without throwing: {error}")
                });
            assert_eq!(
                engine.evaluate("window.__list").expect("valid source"),
                ScriptValue::String(String::new()),
                "{source} rides the empty iterable as zero pairs"
            );
        }
    }

    #[test]
    fn should_prefer_the_iterable_form_over_the_record_form() {
        // The probe-measured precedence (the H9 shape): an object
        // carrying both own string keys and a callable `@@iterator`
        // rides the iterator's pairs — the record keys are ignored.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var o = { a: '1' }; \
                 o[Symbol.iterator] = function* () { yield ['b', '2']; }; \
                 var h = new Headers(o); \
                 var out = []; \
                 h.forEach(function (value, name) { out.push(name + '=' + value); }); \
                 window.__list = out.join(',');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__list").expect("valid source"),
            ScriptValue::String("b=2".to_owned()),
            "the iterable form wins over the record form (the D126 shape)"
        );
    }

    #[test]
    fn should_fail_closed_when_the_iterator_property_is_not_callable() {
        // The probe-measured H16 shape: a present but non-callable
        // `@@iterator` is a `TypeError` — the record path does not ride.
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("var o = { a: '1' }; o[Symbol.iterator] = 42; new Headers(o);")
            .expect_err("a non-callable @@iterator must fail closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_on_the_malformed_iterable_entry_shapes() {
        // The D89 pair gate extends to iterable entries (the
        // probe-measured H3/H6/H8/H14/H15/H17 shapes — the browser
        // throws on a string entry, a non-array entry, a length-mismatch
        // entry, and a non-string member): the realm's strict gate is
        // the aligned parity shape.
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "new Headers(new Set(['a', 'b']))",
            "new Headers((function* () { yield 'xy'; })())",
            "new Headers((function* () { yield { 0: 'a', 1: 'b', length: 2 }; })())",
            "new Headers((function* () { yield ['a', 'b', 'c']; })())",
            "new Headers(new Map([['a', 42]]))",
            "new Headers(new Map([['bad name', 'x']]))",
        ] {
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
    fn should_fail_closed_when_an_iterable_init_never_ends() {
        // The D58 walk-cap posture extends to init iteration: an
        // infinite generator fails closed at the step cap instead of
        // hanging the realm.
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("new Headers((function* () { while (true) yield ['a', 'b']; })());")
            .expect_err("an infinite iterable init must fail closed at the cap");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_keep_the_headers_instance_form_first_for_an_iterable_instance() {
        // The regression pin: a `Headers` instance is itself iterable
        // (the entries shape), but the instance form rides first — the
        // hidden list rides re-gated at the boundary (the D91 shape).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h = new Headers(new Headers([['m', 'n']])); \
                 window.__get = h.get('m');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__get").expect("valid source"),
            ScriptValue::String("n".to_owned()),
            "the Headers instance form rides first (the D91 shape)"
        );
    }

    #[test]
    fn should_set_replace_all_matching_names_case_insensitively() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h = new Headers([['a', '1'], ['B', '2'], ['a', '3']]); \
                 h.set('A', '9'); \
                 var out = []; \
                 h.forEach(function (value, name) { out.push(name + '=' + value); }); \
                 window.__list = out.join(',');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__list").expect("valid source"),
            ScriptValue::String("B=2,A=9".to_owned()),
            "set removes every case-insensitive match and appends the new pair \
             under the given name's case (the WHATWG shape — names ride as given)"
        );
    }

    #[test]
    fn should_append_add_a_pair_without_replacing() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h = new Headers([['a', '1']]); \
                 h.append('a', '2'); \
                 var out = []; \
                 h.forEach(function (value, name) { out.push(name + '=' + value); }); \
                 window.__list = out.join(',');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__list").expect("valid source"),
            ScriptValue::String("a=1,a=2".to_owned()),
            "append adds a pair — duplicates ride as separate entries (the D89 posture)"
        );
    }

    #[test]
    fn should_gate_the_set_and_append_name_and_value() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "var h = new Headers(); h.set('A B', '1');",
            "var h = new Headers(); h.set('a', 42);",
            "var h = new Headers(); h.append('a', '1\\r\\nb: 2');",
            "var h = new Headers(); h.append(42, '1');",
        ] {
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
    fn should_find_has_and_delete_by_ascii_case_insensitive_name() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h = new Headers([['a', '1'], ['b', '2']]); \
                 window.__has = h.has('A'); \
                 window.__miss = h.has('z'); \
                 h.delete('A'); \
                 window.__after = h.has('a'); \
                 var out = []; \
                 h.forEach(function (value, name) { out.push(name); }); \
                 window.__rest = out.join(',');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__has").expect("valid source"),
            ScriptValue::Boolean(true)
        );
        assert_eq!(
            engine.evaluate("window.__miss").expect("valid source"),
            ScriptValue::Boolean(false)
        );
        assert_eq!(
            engine.evaluate("window.__after").expect("valid source"),
            ScriptValue::Boolean(false),
            "delete removes every case-insensitive match"
        );
        assert_eq!(
            engine.evaluate("window.__rest").expect("valid source"),
            ScriptValue::String("b".to_owned())
        );
    }

    #[test]
    fn should_fail_closed_on_a_foreign_receiver() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "var h = new Headers(); var g = h.get; g('x');",
            "var h = new Headers(); var d = h.delete; d('x');",
            "var h = new Headers(); var f = h.forEach; f(function () {});",
            "var h = new Headers(); var k = h.keys; k();",
        ] {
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
    fn should_iterate_the_entries_keys_and_values_iterators_in_order() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h = new Headers([['a', '1'], ['b', '2']]); \
                 window.__e1 = JSON.stringify(h.entries().next().value); \
                 window.__k = h.keys().next().value; \
                 window.__v = h.values().next().value; \
                 var it = h.entries(); \
                 it.next(); it.next(); \
                 window.__done = it.next().done;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__e1").expect("valid source"),
            ScriptValue::String(r#"["a","1"]"#.to_owned()),
            "entries iterates [name, value] pairs"
        );
        assert_eq!(
            engine.evaluate("window.__k").expect("valid source"),
            ScriptValue::String("a".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__v").expect("valid source"),
            ScriptValue::String("1".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__done").expect("valid source"),
            ScriptValue::Boolean(true),
            "the exhausted iterator reads done: true"
        );
    }

    #[test]
    fn should_support_for_of_over_a_headers_instance() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h = new Headers([['a', '1'], ['b', '2']]); \
                 var out = []; \
                 for (var pair of h) { out.push(pair[0] + '=' + pair[1]); } \
                 window.__of = out.join(',');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__of").expect("valid source"),
            ScriptValue::String("a=1,b=2".to_owned()),
            "the Symbol.iterator protocol rides the entries shape"
        );
    }

    #[test]
    fn should_call_the_foreach_callback_per_pair_in_order() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h = new Headers([['a', '1'], ['b', '2']]); \
                 var seen = []; \
                 h.forEach(function (value, name, headers) { \
                     seen.push(name + ':' + value); \
                     window.__is_self = headers === h; \
                 }); \
                 window.__seen = seen.join(','); \
                 var ctx = { n: 0 }; \
                 h.forEach(function () { this.n += 1; }, ctx); \
                 window.__n = ctx.n;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__seen").expect("valid source"),
            ScriptValue::String("a:1,b:2".to_owned()),
            "the callback runs per pair as (value, name, headers)"
        );
        assert_eq!(
            engine.evaluate("window.__is_self").expect("valid source"),
            ScriptValue::Boolean(true),
            "the third argument is the Headers instance"
        );
        assert_eq!(
            engine.evaluate("window.__n").expect("valid source"),
            ScriptValue::Number(2.0),
            "the optional thisArg rides as the callback receiver"
        );
    }

    #[test]
    fn should_fail_closed_on_a_tampered_header_list() {
        // The D56 tamper class: the hidden list is host-written; a
        // tampered value fails closed rather than failing the read.
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var h = new Headers(); \
                 h.__rowser_script_headers_list = 'malformed'; \
                 h.get('a');",
            )
            .expect_err("the tampered list fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_on_a_foreign_iterator_receiver() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var h = new Headers([['a', '1']]); \
                 var n = h.keys().next; \
                 n();",
            )
            .expect_err("the foreign iterator receiver fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }
}
