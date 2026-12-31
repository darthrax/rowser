//! The `URLSearchParams` class object v0 + the `URL.searchParams` getter
//! (docs/decisions.md D101, leg 93): the WHATWG `URLSearchParams`
//! surface over the D89 pair shape — the same typed pairs the request
//! headers ride as (the `build_pair_array` list discipline) — plus the
//! from-scratch application/x-www-form-urlencoded percent-coding the
//! query string rides (the D97 from-scratch precedent — small, fully
//! specified, hermetically vector-testable; zero new external crates).
//!
//! The `URL.searchParams` getter (the D93 recorded refinement closes)
//! exposes the URL's query as a bound `URLSearchParams`: it parses the
//! query component through the urlencoded parser and carries a back
//! reference to the owning URL so a mutation writes the re-serialized
//! query back onto the URL's hidden query property (the browser's live
//! shape — `url.search`/`url.href` observe the mutation).
//!
//! The shape follows the D91/D93/D56 discipline: the instance carries
//! the marker + the pair list + the optional owner as hidden properties,
//! the methods ride as own properties (no prototype layer, the
//! XHR/classList/Headers precedent), the iterator objects repeat the
//! discipline (marker + index + list reference + kind), and every read
//! fails closed on a foreign or tampered receiver (the D56/D76 class).
//! The argument gates are the D90 string-gate shape (a non-string is a
//! `TypeError` — no Web IDL coercion). The name matching is exact
//! (query parameter names are case-sensitive — the browser's shape, a
//! deliberate contrast with the D90/D91 case-insensitive header lookup).
//!
//! Every failure stays fail-closed on the [`ScriptError`](crate::ScriptError)
//! taxonomy — nothing panics, and no vendored-engine type crosses this
//! crate's API. The recorded v0 refinements live in D101.

use boa_engine::{
    Context, JsArgs, JsObject, JsResult, JsString, JsSymbol, JsValue, NativeFunction,
    object::{
        FunctionObjectBuilder, ObjectInitializer,
        builtins::{JsArray, JsFunction},
    },
    property::{Attribute, PropertyKey},
};

use crate::dom::type_error;
use crate::engine::ScriptError;
use crate::fetch::{build_pair_array, read_iterable_pairs, read_pair_array};

/// The hidden marker property on a URLSearchParams instance — the
/// receiver gate for every method (a foreign receiver is a `TypeError`,
/// the D76/D90 shape). Page script could inspect or tamper with it —
/// the v0 realm has no isolation beyond the seam (the D56 recorded
/// class).
const SEARCH_PARAMS_MARKER: &str = "__rowser_script_url_search_params";

/// The hidden property on a URLSearchParams instance carrying the pair
/// list — the D89 `build_pair_array` shape (a `JsArray` of two-string
/// pair arrays), the D56 hidden-state discipline.
const SEARCH_PARAMS_LIST_PROPERTY: &str = "__rowser_script_url_search_params_list";

/// The hidden property on a URLSearchParams instance carrying the
/// owning URL object (the live write-back target — `undefined` for a
/// standalone `new URLSearchParams(...)`).
const SEARCH_PARAMS_OWNER_PROPERTY: &str = "__rowser_script_url_search_params_owner";

/// The hidden marker property on a URLSearchParams iterator — the
/// receiver gate for `next` (the D76/D90 shape).
const ITERATOR_MARKER: &str = "__rowser_script_url_search_params_iterator";

/// The iterator's read position (the hidden index — the D56 discipline).
const ITERATOR_INDEX_PROPERTY: &str = "__rowser_script_url_search_params_iterator_index";

/// The iterator's pair-list reference (the D89 pair-array shape — the
/// reference is live; a mutation mid-iteration is recorded).
const ITERATOR_LIST_PROPERTY: &str = "__rowser_script_url_search_params_iterator_list";

/// The iterator's kind: `"keys"`, `"values"`, or `"entries"` (the item
/// shape selector).
const ITERATOR_KIND_PROPERTY: &str = "__rowser_script_url_search_params_iterator_kind";

/// Installs the `URLSearchParams` global into a fresh realm. Called from
/// [`JsEngine::new`](crate::JsEngine::new); fail-closed — a construction
/// failure is a [`ScriptError::Engine`].
pub(crate) fn install(context: &mut Context) -> Result<(), ScriptError> {
    let constructor = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(url_search_params_constructor),
    )
    .name("URLSearchParams")
    .length(1)
    .constructor(true)
    .build();
    context
        .global_object()
        .set(
            JsString::from("URLSearchParams"),
            constructor,
            true,
            context,
        )
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    Ok(())
}

/// The `URLSearchParams` constructor (D101): `new URLSearchParams([init])`
/// — the init is `undefined`/`null` (empty), a string (the urlencoded
/// parser), an array of `[name, value]` pairs, a record (own string keys,
/// string values — the D89/D91 precedent), or another `URLSearchParams`
/// (the copy form). The instance rides the D56 hidden-state discipline:
/// the marker + the pair list + the (absent) owner as hidden properties,
/// the methods as own properties (no prototype layer, recorded). A call
/// without `new` is the browser's `TypeError` shape (the headers
/// constructor precedent).
fn url_search_params_constructor(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    if this.is_undefined() {
        return Err(type_error(
            "Failed to construct 'URLSearchParams': please use the 'new' operator",
        ));
    }
    let init = args.get_or_undefined(0).clone();
    let pairs = read_init_pairs(init, context)?;
    let instance = build_instance(&pairs, None, context)?;
    Ok(instance.into())
}

/// Reads the constructor's init into typed pairs (D101): `undefined`/
/// `null` → empty; a string → the urlencoded parser; a `URLSearchParams`
/// instance → the copy form; an array of pairs; else a record (own
/// string keys, string values — the D89 record-walk shape). Fail-closed
/// on a malformed shape (the D56 class).
fn read_init_pairs(init: JsValue, context: &mut Context) -> JsResult<Vec<(String, String)>> {
    if init.is_undefined() || init.is_null() {
        return Ok(Vec::new());
    }
    if init.is_string() {
        let input = init
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default();
        return Ok(parse_urlencoded(&input));
    }
    let object = init.as_object().ok_or_else(|| {
        type_error(
            "Failed to construct 'URLSearchParams': the init must be a string, an array of pairs, or an object",
        )
    })?;
    // The copy form first (a URLSearchParams instance is an object whose
    // own keys are the hidden state — the record walk must not see them).
    if let Some(pairs) = read_search_params_instance(&object, context)? {
        return Ok(pairs);
    }
    // The array-of-pairs form.
    if let Ok(array) = JsArray::from_object(object.clone()) {
        return read_pair_array(&array, context);
    }
    // The iterable form (D126): a callable @@iterator rides as pairs —
    // the Map/Set/generator inits (the probe-measured browser shape;
    // the iterator form wins over the record form — the U8 precedence).
    if let Some(pairs) =
        read_iterable_pairs(&object, context, "Failed to construct 'URLSearchParams'")?
    {
        return Ok(pairs);
    }
    // The record shape: own keys (the D89 record walk's key handling),
    // string values only.
    let mut pairs = Vec::new();
    for key in object.own_property_keys(context)? {
        let name = match key {
            PropertyKey::String(text) => text.to_std_string_lossy(),
            PropertyKey::Index(index) => index.get().to_string(),
            PropertyKey::Symbol(_) => continue,
        };
        let value = object.get(JsString::from(name.as_str()), context)?;
        if !value.is_string() {
            return Err(type_error(
                "Failed to construct 'URLSearchParams': the init values must be strings",
            ));
        }
        let value = value
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default();
        pairs.push((name, value));
    }
    Ok(pairs)
}

/// Builds a URLSearchParams instance bound to an owning URL object (the
/// `URL.searchParams` getter's builder — D101): the query string parses
/// through the urlencoded parser and the instance carries the owner for
/// the live write-back. Crate-visible: [`crate::url`] rides it.
pub(crate) fn build_bound_instance(
    query: Option<&str>,
    owner: JsObject,
    context: &mut Context,
) -> JsResult<JsObject> {
    let pairs = match query {
        Some(query) => parse_urlencoded(query),
        None => Vec::new(),
    };
    build_instance(&pairs, Some(&owner), context)
}

/// Builds a URLSearchParams instance over `pairs` (D101): the marker +
/// the pair list (the D89 `build_pair_array` shape) + the optional owner
/// as hidden properties, the methods as own properties (no prototype
/// layer, recorded), the `size` getter as an accessor, and the
/// `[Symbol.iterator]` protocol over the entries shape.
fn build_instance(
    pairs: &[(String, String)],
    owner: Option<&JsObject>,
    context: &mut Context,
) -> JsResult<JsObject> {
    let list = build_pair_array(pairs, context)?;
    let owner_value = match owner {
        Some(object) => JsValue::from(object.clone()),
        None => JsValue::undefined(),
    };
    // The methods are built first (the D91 class-shape order) — the
    // initializer chain below must not borrow `context` again.
    let append = method(context, "append", 2, append_shim);
    let delete = method(context, "delete", 1, delete_shim);
    let entries = method(context, "entries", 0, entries_shim);
    let for_each = method(context, "forEach", 1, for_each_shim);
    let get = method(context, "get", 1, get_shim);
    let get_all = method(context, "getAll", 1, get_all_shim);
    let has = method(context, "has", 1, has_shim);
    let keys = method(context, "keys", 0, keys_shim);
    let set = method(context, "set", 2, set_shim);
    let sort = method(context, "sort", 0, sort_shim);
    let to_string = method(context, "toString", 0, to_string_shim);
    let values = method(context, "values", 0, values_shim);
    let size_get = method(context, "size", 0, size_shim);
    let symbol_iterator = method(context, "[Symbol.iterator]", 0, symbol_iterator_shim);
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(JsString::from(SEARCH_PARAMS_MARKER), true, Attribute::all())
        .property(
            JsString::from(SEARCH_PARAMS_LIST_PROPERTY),
            list,
            Attribute::all(),
        )
        .property(
            JsString::from(SEARCH_PARAMS_OWNER_PROPERTY),
            owner_value,
            Attribute::all(),
        )
        .property(JsString::from("append"), append, Attribute::all())
        .property(JsString::from("delete"), delete, Attribute::all())
        .property(JsString::from("entries"), entries, Attribute::all())
        .property(JsString::from("forEach"), for_each, Attribute::all())
        .property(JsString::from("get"), get, Attribute::all())
        .property(JsString::from("getAll"), get_all, Attribute::all())
        .property(JsString::from("has"), has, Attribute::all())
        .property(JsString::from("keys"), keys, Attribute::all())
        .property(JsString::from("set"), set, Attribute::all())
        .property(JsString::from("sort"), sort, Attribute::all())
        .property(JsString::from("toString"), to_string, Attribute::all())
        .property(JsString::from("values"), values, Attribute::all())
        .accessor(
            JsString::from("size"),
            Some(size_get),
            None,
            Attribute::all(),
        )
        .property(JsSymbol::iterator(), symbol_iterator, Attribute::all());
    Ok(initializer.build())
}

/// Builds one named native method (the D91 class-shape helper).
fn method(
    context: &mut Context,
    name: &str,
    length: usize,
    shim: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> JsFunction {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(shim))
        .name(name)
        .length(length)
        .build()
}

/// The URLSearchParams-instance conversion check (D101): `Some(pairs)`
/// when the object is a URLSearchParams instance (the marker + a
/// well-formed list), `None` when it is not (no marker). A
/// present-but-malformed marker or list fails closed (the D56 tamper
/// class — the constructor's copy form rides it).
fn read_search_params_instance(
    object: &JsObject,
    context: &mut Context,
) -> JsResult<Option<Vec<(String, String)>>> {
    let marker = object.get(JsString::from(SEARCH_PARAMS_MARKER), context)?;
    if marker.is_undefined() {
        return Ok(None);
    }
    if marker.as_boolean() != Some(true) {
        return Err(type_error("the URLSearchParams instance is malformed"));
    }
    let list = read_pair_list(object, context)?;
    Ok(Some(read_pair_array(&list, context)?))
}

/// The receiver gate (the D76/D90 foreign-receiver shape): a foreign
/// `this` is a `TypeError`. `who` names the method in the message.
fn require_search_params_instance(
    this: &JsValue,
    context: &mut Context,
    who: &str,
) -> JsResult<JsObject> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} must be called on a URLSearchParams")))?;
    let marker = object.get(JsString::from(SEARCH_PARAMS_MARKER), context)?;
    if marker.as_boolean() != Some(true) {
        return Err(type_error(format!(
            "{who} must be called on a URLSearchParams"
        )));
    }
    Ok(object)
}

/// The pair-list read (fail-closed — the D56 tamper class): a malformed
/// hidden list is a `TypeError`.
fn read_pair_list(instance: &JsObject, context: &mut Context) -> JsResult<JsArray> {
    let value = instance.get(JsString::from(SEARCH_PARAMS_LIST_PROPERTY), context)?;
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the URLSearchParams pair list is malformed"))?;
    JsArray::from_object(object)
        .map_err(|_| type_error("the URLSearchParams pair list is malformed"))
}

/// The argument gate (the D90 string shape): a non-string is a
/// `TypeError`. `who` names the method, `what` the argument.
fn require_pair_string(value: JsValue, who: &str, what: &str) -> JsResult<String> {
    if !value.is_string() {
        return Err(type_error(format!("{who}: {what} must be a string")));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// Appends one `[name, value]` pair to the list (the D89 pair shape).
fn push_pair(list: &JsArray, name: &str, value: &str, context: &mut Context) -> JsResult<()> {
    let pair = JsArray::new(context)?;
    pair.push(JsString::from(name), context)?;
    pair.push(JsString::from(value), context)?;
    list.push(JsObject::from(pair), context)?;
    Ok(())
}

/// Removes every pair whose name matches `name` exactly, in place (the
/// splice-descending shape — the list object's identity rides, so a live
/// iterator reference stays paired). Query parameter names are
/// case-sensitive (the browser's shape — a contrast with the D90/D91
/// case-insensitive header lookup).
fn remove_matching_pairs(list: &JsArray, name: &str, context: &mut Context) -> JsResult<()> {
    let pairs = read_pair_array(list, context)?;
    let mut matches = Vec::new();
    for (index, (pair_name, _)) in pairs.iter().enumerate() {
        if pair_name == name {
            matches.push(index);
        }
    }
    for index in matches.into_iter().rev() {
        list.splice(index as u32, Some(1), &[], context)?;
    }
    Ok(())
}

/// Writes the re-serialized query back onto the owning URL (the D101
/// live write-back): a standalone instance (no owner) is a no-op; a
/// bound instance re-serializes its pair list and sets the owner's
/// hidden query property (`None` clears it so the serialization drops
/// the `?`). Fail-closed on a malformed owner (the D56 class).
fn write_back(instance: &JsObject, context: &mut Context) -> JsResult<()> {
    let owner_value = instance.get(JsString::from(SEARCH_PARAMS_OWNER_PROPERTY), context)?;
    if owner_value.is_undefined() || owner_value.is_null() {
        return Ok(());
    }
    let owner = owner_value
        .as_object()
        .ok_or_else(|| type_error("URLSearchParams: the owning URL is malformed"))?;
    let list = read_pair_list(instance, context)?;
    let pairs = read_pair_array(&list, context)?;
    let query = serialize_urlencoded(&pairs);
    let query = if query.is_empty() { None } else { Some(query) };
    crate::url::write_back_query(&owner, query.as_deref(), context)
}

/// The `searchParams.append(name, value)` method (D101): adds a pair —
/// duplicates ride as separate entries (the D89 posture); the live
/// write-back rides when bound.
fn append_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.append")?;
    let name = require_pair_string(
        args.get_or_undefined(0).clone(),
        "URLSearchParams.append",
        "the name",
    )?;
    let value = require_pair_string(
        args.get_or_undefined(1).clone(),
        "URLSearchParams.append",
        "the value",
    )?;
    let list = read_pair_list(&instance, context)?;
    push_pair(&list, &name, &value, context)?;
    write_back(&instance, context)?;
    Ok(JsValue::undefined())
}

/// The `searchParams.set(name, value)` method (D101): replaces every
/// exact name match with the new pair appended at the end (the WHATWG
/// set shape); the live write-back rides when bound.
fn set_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.set")?;
    let name = require_pair_string(
        args.get_or_undefined(0).clone(),
        "URLSearchParams.set",
        "the name",
    )?;
    let value = require_pair_string(
        args.get_or_undefined(1).clone(),
        "URLSearchParams.set",
        "the value",
    )?;
    let list = read_pair_list(&instance, context)?;
    remove_matching_pairs(&list, &name, context)?;
    push_pair(&list, &name, &value, context)?;
    write_back(&instance, context)?;
    Ok(JsValue::undefined())
}

/// The `searchParams.delete(name)` method (D101): removes every exact
/// name match; the return is `undefined` (the browser's shape); the live
/// write-back rides when bound.
fn delete_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.delete")?;
    let name = require_pair_string(
        args.get_or_undefined(0).clone(),
        "URLSearchParams.delete",
        "the name",
    )?;
    let list = read_pair_list(&instance, context)?;
    remove_matching_pairs(&list, &name, context)?;
    write_back(&instance, context)?;
    Ok(JsValue::undefined())
}

/// The `searchParams.get(name)` method (D101): the exact-name first
/// match — a missing name reads `null`. No name gate on the read (the
/// browser's lookup shape — an invalid name simply matches nothing).
fn get_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.get")?;
    let name = require_pair_string(
        args.get_or_undefined(0).clone(),
        "URLSearchParams.get",
        "the name",
    )?;
    let list = read_pair_list(&instance, context)?;
    for (pair_name, value) in read_pair_array(&list, context)? {
        if pair_name == name {
            return Ok(JsValue::from(JsString::from(value)));
        }
    }
    Ok(JsValue::null())
}

/// The `searchParams.getAll(name)` method (D101): every exact name
/// match as an array of values (empty when none match).
fn get_all_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.getAll")?;
    let name = require_pair_string(
        args.get_or_undefined(0).clone(),
        "URLSearchParams.getAll",
        "the name",
    )?;
    let list = read_pair_list(&instance, context)?;
    let array = JsArray::new(context)?;
    for (pair_name, value) in read_pair_array(&list, context)? {
        if pair_name == name {
            array.push(JsString::from(value), context)?;
        }
    }
    Ok(JsValue::from(JsObject::from(array)))
}

/// The `searchParams.has(name)` method (D101): the exact-name presence
/// check — a boolean, never a throw on a missing name.
fn has_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.has")?;
    let name = require_pair_string(
        args.get_or_undefined(0).clone(),
        "URLSearchParams.has",
        "the name",
    )?;
    let list = read_pair_list(&instance, context)?;
    let found = read_pair_array(&list, context)?
        .iter()
        .any(|(pair_name, _)| pair_name == &name);
    Ok(JsValue::from(found))
}

/// The `searchParams.sort()` method (D101): orders the pairs by name
/// (stable within a name — the Rust stable sort); the live write-back
/// rides when bound.
fn sort_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.sort")?;
    let list = read_pair_list(&instance, context)?;
    let mut pairs = read_pair_array(&list, context)?;
    pairs.sort_by(|left, right| left.0.cmp(&right.0));
    let length = list.length(context)?;
    list.splice(0, Some(length as u32), &[], context)?;
    for (name, value) in &pairs {
        push_pair(&list, name, value, context)?;
    }
    write_back(&instance, context)?;
    Ok(JsValue::undefined())
}

/// The `searchParams.toString()` method (D101): the urlencoded
/// serialization of the pair list (the single source — the same
/// percent-coding the parse rides).
fn to_string_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.toString")?;
    let list = read_pair_list(&instance, context)?;
    let pairs = read_pair_array(&list, context)?;
    Ok(JsValue::from(JsString::from(serialize_urlencoded(&pairs))))
}

/// The `searchParams.size` getter (D101): the pair-list length (the
/// `classList.length` precedent — no setter in v0).
fn size_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.size")?;
    let list = read_pair_list(&instance, context)?;
    let length = list.length(context)?;
    Ok(JsValue::from(length as u32))
}

/// The `searchParams.forEach(callback[, thisArg])` method (D101): the
/// callback runs per pair as `(value, name, parent)` in list order — the
/// list is read once at call time (a mutation mid-iteration cannot
/// reshape the running pass — recorded).
fn for_each_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.forEach")?;
    let callback = args
        .get_or_undefined(0)
        .clone()
        .as_callable()
        .ok_or_else(|| type_error("URLSearchParams.forEach: the callback must be a function"))?;
    let this_arg = args.get_or_undefined(1).clone();
    let list = read_pair_list(&instance, context)?;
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

/// The `searchParams.keys()` method (D101): an iterator over the
/// parameter names in list order.
fn keys_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.keys")?;
    let list = read_pair_list(&instance, context)?;
    Ok(build_iterator(&list, "keys", context)?.into())
}

/// The `searchParams.values()` method (D101): an iterator over the
/// parameter values in list order.
fn values_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.values")?;
    let list = read_pair_list(&instance, context)?;
    Ok(build_iterator(&list, "values", context)?.into())
}

/// The `searchParams.entries()` method (D101): an iterator over the
/// `[name, value]` pairs in list order.
fn entries_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let instance = require_search_params_instance(this, context, "URLSearchParams.entries")?;
    let list = read_pair_list(&instance, context)?;
    Ok(build_iterator(&list, "entries", context)?.into())
}

/// The `[Symbol.iterator]` method (D101): the for-of protocol over the
/// entries shape — the browser's `for (const [name, value] of sp)`
/// shape.
fn symbol_iterator_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let instance =
        require_search_params_instance(this, context, "URLSearchParams[Symbol.iterator]")?;
    let list = read_pair_list(&instance, context)?;
    Ok(build_iterator(&list, "entries", context)?.into())
}

/// Builds one iterator object (D101): the hidden marker + index + list
/// reference + kind (the D56 discipline) and the `next` method as an own
/// property (the v0 shape — the D91 Headers iterator precedent).
fn build_iterator(list: &JsArray, kind: &str, context: &mut Context) -> JsResult<JsObject> {
    let next = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(iterator_next_shim),
    )
    .name("next")
    .length(0)
    .build();
    let self_iterator = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(iterator_self_shim),
    )
    .name("[Symbol.iterator]")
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
        .property(JsSymbol::iterator(), self_iterator, Attribute::all())
        .build();
    Ok(iterator)
}

/// The iterator's `[Symbol.iterator]` method (D101): iterators are
/// iterable — the method returns the iterator itself (the browser's
/// shape — `for (const k of sp.keys())` rides it; a refinement over the
/// D91 iterator shape, whose for-of tests iterate the instance rather
/// than the iterator object).
fn iterator_self_shim(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    Ok(this.clone())
}

/// The iterator's `next()` method (D101): `{ value, done }` over the
/// list — the kind selects the item shape (keys → the name, values →
/// the value, entries → the `[name, value]` pair). The exhausted
/// iterator reads `{ value: undefined, done: true }`. Fail-closed on a
/// foreign receiver or a tampered field (the D56 class).
fn iterator_next_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let iterator = this.as_object().ok_or_else(|| {
        type_error("the URLSearchParams iterator's next must be called on an iterator")
    })?;
    let marker = iterator.get(JsString::from(ITERATOR_MARKER), context)?;
    if marker.as_boolean() != Some(true) {
        return Err(type_error(
            "the URLSearchParams iterator's next must be called on an iterator",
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
                Err(type_error(
                    "the URLSearchParams iterator's kind is malformed",
                ))
            }
        })?;
    let list_value = iterator
        .get(JsString::from(ITERATOR_LIST_PROPERTY), context)
        .map_err(|_| type_error("the URLSearchParams iterator's list is malformed"))?;
    let list_object = list_value
        .as_object()
        .ok_or_else(|| type_error("the URLSearchParams iterator's list is malformed"))?;
    let list = JsArray::from_object(list_object)
        .map_err(|_| type_error("the URLSearchParams iterator's list is malformed"))?;
    let length = list.length(context)?;
    if u64::from(index) >= length {
        return build_iteration_result(&JsValue::undefined(), true, context);
    }
    let pair_value = list.at(index as i64, context)?;
    let pair_object = pair_value
        .as_object()
        .ok_or_else(|| type_error("the parameter pair is malformed"))?;
    let pair = JsArray::from_object(pair_object.clone())
        .map_err(|_| type_error("the parameter pair is malformed"))?;
    if pair.length(context)? != 2 {
        return Err(type_error(
            "the parameter pair must hold exactly two strings",
        ));
    }
    let name = pair_string_at(&pair, 0, context)?;
    let value = pair_string_at(&pair, 1, context)?;
    let item = match kind.as_str() {
        "keys" => JsValue::from(JsString::from(name)),
        "values" => JsValue::from(JsString::from(value)),
        "entries" => pair_object.into(),
        _ => {
            return Err(type_error(
                "the URLSearchParams iterator's kind is malformed",
            ));
        }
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
        return Err(type_error(
            "the URLSearchParams iterator's index is malformed",
        ));
    }
    u32::try_from(value as u64)
        .map_err(|_| type_error("the URLSearchParams iterator's index is malformed"))
}

/// Builds the `{ value, done }` iteration result (the D91 iterator
/// shape).
fn build_iteration_result(value: &JsValue, done: bool, context: &mut Context) -> JsResult<JsValue> {
    let result = ObjectInitializer::new(context)
        .property(JsString::from("value"), value.clone(), Attribute::all())
        .property(JsString::from("done"), done, Attribute::all())
        .build();
    Ok(result.into())
}

/// One pair member as an owned string. Fail-closed on a non-string
/// (the D56 class).
fn pair_string_at(array: &JsArray, index: i64, context: &mut Context) -> JsResult<String> {
    let value = array.at(index, context)?;
    if !value.is_string() {
        return Err(type_error(
            "the parameter pair must hold exactly two strings",
        ));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// Percent-encodes one string for the application/x-www-form-urlencoded
/// serializer (D101): space → `+`, the urlencoded byte set (alphanumerics
/// plus `-` `.` `_` `~`) rides verbatim, every other byte percent-encodes
/// (`%XX`, uppercase hex). The input rides as UTF-8 bytes (the spec
/// percent-encodes the UTF-8 encoding).
fn urlencoded_encode(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        if *byte == b' ' {
            output.push('+');
        } else if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            output.push(char::from(*byte));
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

/// One ASCII hex digit as its `0..=15` value (`None` otherwise).
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes one string (D101): `+` → space, `%XX` → the byte, a
/// malformed `%` sequence rides literally, then UTF-8 decodes with
/// replacement (the spec's lossy decode).
fn urlencoded_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                output.push(b' ');
                index += 1;
            }
            b'%' => {
                let high = bytes.get(index + 1).and_then(|byte| hex_value(*byte));
                let low = bytes.get(index + 2).and_then(|byte| hex_value(*byte));
                match (high, low) {
                    (Some(high), Some(low)) => {
                        output.push(high << 4 | low);
                        index += 3;
                    }
                    _ => {
                        output.push(b'%');
                        index += 1;
                    }
                }
            }
            byte => {
                output.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

/// Parses a query string into name-value pairs (D101): split on `&`,
/// skip empty segments (the browser's `&&`/leading/trailing-`&` shape),
/// split each on the first `=` (a valueless pair reads an empty value),
/// percent-decode both sides.
fn parse_urlencoded(input: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for segment in input.split('&') {
        if segment.is_empty() {
            continue;
        }
        let (name, value) = match segment.split_once('=') {
            Some((name, value)) => (name, value),
            None => (segment, ""),
        };
        pairs.push((urlencoded_decode(name), urlencoded_decode(value)));
    }
    pairs
}

/// Serializes name-value pairs into a query string (D101): each pair as
/// `name=value` (percent-encoded), joined with `&`.
fn serialize_urlencoded(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{}={}", urlencoded_encode(name), urlencoded_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
mod tests {
    use crate::engine::{JsEngine, ScriptError, ScriptValue};

    // ---- percent-coding unit tests (the pure functions) ----

    #[test]
    fn should_encode_space_as_plus_and_percent_encode_the_rest() {
        assert_eq!(super::urlencoded_encode("a b"), "a+b");
        assert_eq!(super::urlencoded_encode("a=b&c"), "a%3Db%26c");
        assert_eq!(super::urlencoded_encode("héllo"), "h%C3%A9llo");
        assert_eq!(
            super::urlencoded_encode("AZaz09-._~"),
            "AZaz09-._~",
            "the urlencoded byte set rides verbatim"
        );
    }

    #[test]
    fn should_decode_plus_and_percent_escapes() {
        assert_eq!(super::urlencoded_decode("a+b"), "a b");
        assert_eq!(super::urlencoded_decode("a%3Db%26c"), "a=b&c");
        assert_eq!(super::urlencoded_decode("h%C3%A9llo"), "héllo");
    }

    #[test]
    fn should_decode_a_malformed_percent_sequence_literally() {
        assert_eq!(super::urlencoded_decode("100%zz"), "100%zz");
        assert_eq!(super::urlencoded_decode("50%"), "50%");
    }

    #[test]
    fn should_replacement_decode_invalid_utf8() {
        // "%FF" is not valid UTF-8 on its own — the replacement char.
        assert_eq!(super::urlencoded_decode("%FF"), "\u{fffd}");
    }

    #[test]
    fn should_skip_empty_segments_when_parsing() {
        assert_eq!(
            super::parse_urlencoded("a=1&&b=2"),
            vec![
                ("a".to_owned(), "1".to_owned()),
                ("b".to_owned(), "2".to_owned())
            ]
        );
        assert!(super::parse_urlencoded("&").is_empty());
        assert!(super::parse_urlencoded("").is_empty());
    }

    #[test]
    fn should_parse_a_valueless_pair_as_an_empty_value() {
        assert_eq!(
            super::parse_urlencoded("k"),
            vec![("k".to_owned(), String::new())]
        );
        assert_eq!(
            super::parse_urlencoded("=v"),
            vec![(String::new(), "v".to_owned())]
        );
    }

    #[test]
    fn should_split_on_the_first_equals_only() {
        assert_eq!(
            super::parse_urlencoded("a=1=2"),
            vec![("a".to_owned(), "1=2".to_owned())]
        );
    }

    #[test]
    fn should_round_trip_a_query_string() {
        let pairs = vec![
            ("a".to_owned(), "1".to_owned()),
            ("b c".to_owned(), "d=e".to_owned()),
        ];
        let serialized = super::serialize_urlencoded(&pairs);
        assert_eq!(serialized, "a=1&b+c=d%3De");
        assert_eq!(super::parse_urlencoded(&serialized), pairs);
    }

    // ---- realm-driven tests (the URLSearchParams class) ----

    #[test]
    fn should_construct_an_empty_search_params() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var sp = new URLSearchParams(); \
                 window.__size = sp.size; \
                 window.__str = sp.toString();",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__size").expect("valid source"),
            ScriptValue::Number(0.0),
            "an empty URLSearchParams has size 0"
        );
        assert_eq!(
            engine.evaluate("window.__str").expect("valid source"),
            ScriptValue::String(String::new()),
            "an empty URLSearchParams serializes to the empty string"
        );
    }

    #[test]
    fn should_parse_a_string_init() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var sp = new URLSearchParams('a=1&b=2'); \
                 window.__size = sp.size; \
                 window.__a = sp.get('a'); \
                 window.__b = sp.get('b'); \
                 window.__str = sp.toString();",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__size").expect("valid source"),
            ScriptValue::Number(2.0)
        );
        assert_eq!(
            engine.evaluate("window.__a").expect("valid source"),
            ScriptValue::String("1".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__b").expect("valid source"),
            ScriptValue::String("2".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__str").expect("valid source"),
            ScriptValue::String("a=1&b=2".to_owned())
        );
    }

    #[test]
    fn should_parse_a_record_init() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var sp = new URLSearchParams({a: '1', b: '2'}); \
                 window.__a = sp.get('a'); \
                 window.__b = sp.get('b'); \
                 window.__size = sp.size;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__a").expect("valid source"),
            ScriptValue::String("1".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__b").expect("valid source"),
            ScriptValue::String("2".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__size").expect("valid source"),
            ScriptValue::Number(2.0)
        );
    }

    #[test]
    fn should_parse_an_array_of_pairs_init() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var sp = new URLSearchParams([['a', '1'], ['b', '2']]); \
                 window.__a = sp.get('a'); \
                 window.__b = sp.get('b'); \
                 window.__size = sp.size;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__a").expect("valid source"),
            ScriptValue::String("1".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__b").expect("valid source"),
            ScriptValue::String("2".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__size").expect("valid source"),
            ScriptValue::Number(2.0)
        );
    }

    #[test]
    fn should_ride_the_iterable_init_shapes_as_pairs() {
        // The D126 close (the D125 recorded iterable-init candidate):
        // the browser rides a `Map`/`Set`/generator init as pairs (the
        // probe-measured U1/U2/U4 shapes) — the realm's record path
        // read them empty.
        let mut engine = JsEngine::new().expect("the engine builds");
        let shapes: [(&str, &str); 3] = [
            (
                "new URLSearchParams(new Map([['a', '1'], ['b', '2']]))",
                "a=1&b=2",
            ),
            ("new URLSearchParams(new Set([['c', '3']]))", "c=3"),
            (
                "new URLSearchParams((function* () { yield ['e', '5']; })())",
                "e=5",
            ),
        ];
        for (source, expected) in shapes {
            engine
                .evaluate(&format!(
                    "var sp = {source}; window.__list = String(sp); window.__size = sp.size;"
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
    fn should_prefer_the_iterable_form_over_the_record_form() {
        // The probe-measured precedence (the U8 shape): an object
        // carrying both own string keys and a callable `@@iterator`
        // rides the iterator's pairs — the record keys are ignored.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var o = { x: '9' }; \
                 o[Symbol.iterator] = function* () { yield ['g', '7']; }; \
                 window.__list = String(new URLSearchParams(o));",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__list").expect("valid source"),
            ScriptValue::String("g=7".to_owned()),
            "the iterable form wins over the record form (the D126 shape)"
        );
    }

    #[test]
    fn should_fail_closed_on_a_string_entry_from_an_iterable_init() {
        // The probe-measured U3 shape: a string entry is not a
        // sequence — the realm's pair gate fails closed (the browser
        // throws the same class).
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("new URLSearchParams(new Set(['d', '4']))")
            .expect_err("a string entry must fail closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_on_a_flat_sequence_init() {
        // The semantic pin (the D61/D81 noted class): a flat sequence
        // init is not a pair list — the realm's array gate fails closed
        // (the probe-measured U5 shape — the browser throws the same
        // class); the iterable branch must not make it ride.
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("new URLSearchParams(['f', '6', 'g', '7'])")
            .expect_err("a flat sequence init must fail closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_reject_a_call_without_new() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let result = engine.evaluate("URLSearchParams('a=1')");
        assert!(
            result.is_err(),
            "a call without `new` is the browser's TypeError shape"
        );
    }

    #[test]
    fn should_append_get_and_get_all() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var sp = new URLSearchParams(); \
                 sp.append('a', '1'); \
                 sp.append('a', '2'); \
                 window.__size = sp.size; \
                 window.__a = sp.get('a'); \
                 window.__all = JSON.stringify(sp.getAll('a'));",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__size").expect("valid source"),
            ScriptValue::Number(2.0),
            "duplicates ride as separate entries (the D89 posture)"
        );
        assert_eq!(
            engine.evaluate("window.__a").expect("valid source"),
            ScriptValue::String("1".to_owned()),
            "get reads the first match"
        );
        assert_eq!(
            engine.evaluate("window.__all").expect("valid source"),
            ScriptValue::String("[\"1\",\"2\"]".to_owned()),
            "getAll reads every match"
        );
    }

    #[test]
    fn should_set_replacing_all_matches() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var sp = new URLSearchParams('a=1&a=2&b=3'); \
                 sp.set('a', '9'); \
                 window.__str = sp.toString();",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__str").expect("valid source"),
            ScriptValue::String("b=3&a=9".to_owned()),
            "set replaces every match, appended at the end (the WHATWG set shape)"
        );
    }

    #[test]
    fn should_delete_all_matches() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var sp = new URLSearchParams('a=1&b=3&a=2'); \
                 sp.delete('a'); \
                 window.__str = sp.toString(); \
                 window.__has = sp.has('a');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__str").expect("valid source"),
            ScriptValue::String("b=3".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__has").expect("valid source"),
            ScriptValue::Boolean(false)
        );
    }

    #[test]
    fn should_sort_by_name_stably() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var sp = new URLSearchParams('b=2&a=1&b=1'); \
                 sp.sort(); \
                 window.__str = sp.toString();",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__str").expect("valid source"),
            ScriptValue::String("a=1&b=2&b=1".to_owned()),
            "sort orders by name, stable within a name"
        );
    }

    #[test]
    fn should_iterate_keys_values_and_entries() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var sp = new URLSearchParams('a=1&b=2'); \
                 var keys = []; var values = []; var entries = []; \
                 for (const k of sp.keys()) keys.push(k); \
                 for (const v of sp.values()) values.push(v); \
                 for (const [n, v] of sp) entries.push(n + ':' + v); \
                 window.__keys = keys.join(','); \
                 window.__values = values.join(','); \
                 window.__entries = entries.join(',');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__keys").expect("valid source"),
            ScriptValue::String("a,b".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__values").expect("valid source"),
            ScriptValue::String("1,2".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__entries").expect("valid source"),
            ScriptValue::String("a:1,b:2".to_owned()),
            "for-of rides [Symbol.iterator] over the entries shape"
        );
    }

    #[test]
    fn should_run_for_each_per_pair() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var sp = new URLSearchParams('a=1&b=2'); \
                 var seen = []; \
                 sp.forEach(function(value, name, parent) { \
                   seen.push(value + '/' + name + '/' + (parent === sp)); \
                 }); \
                 window.__seen = seen.join(',');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__seen").expect("valid source"),
            ScriptValue::String("1/a/true,2/b/true".to_owned()),
            "the callback runs per pair as (value, name, parent)"
        );
    }

    #[test]
    fn should_fail_closed_on_a_foreign_receiver() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var sp = new URLSearchParams('a=1'); \
                 var get = sp.get; \
                 window.__threw = (function() { \
                   try { get.call({ not: 'a urlsearchparams' }, 'a'); return false; } \
                   catch (e) { return e.name === 'TypeError'; } \
                 })();",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__threw").expect("valid source"),
            ScriptValue::Boolean(true),
            "a method called on a foreign receiver fails closed with a TypeError (the D56/D76 class)"
        );
    }

    #[test]
    fn should_not_have_a_prototype_layer() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("window.__proto = URLSearchParams.prototype;")
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__proto").expect("valid source"),
            ScriptValue::Undefined,
            "URLSearchParams.prototype is undefined (the D91/D93 posture)"
        );
    }

    // ---- URL.searchParams tests ----

    #[test]
    fn should_expose_search_params_from_the_url_query() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var u = new URL('https://example.com/a?x=1&y=2#f'); \
                 window.__x = u.searchParams.get('x'); \
                 window.__y = u.searchParams.get('y'); \
                 window.__size = u.searchParams.size;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__x").expect("valid source"),
            ScriptValue::String("1".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__y").expect("valid source"),
            ScriptValue::String("2".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__size").expect("valid source"),
            ScriptValue::Number(2.0)
        );
    }

    #[test]
    fn should_expose_empty_search_params_for_a_queryless_url() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var u = new URL('https://example.com/a'); \
                 window.__size = u.searchParams.size; \
                 window.__str = u.searchParams.toString();",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__size").expect("valid source"),
            ScriptValue::Number(0.0)
        );
        assert_eq!(
            engine.evaluate("window.__str").expect("valid source"),
            ScriptValue::String(String::new())
        );
    }

    #[test]
    fn should_write_back_a_mutation_to_the_url_search() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var u = new URL('https://example.com/a?x=1'); \
                 u.searchParams.append('z', '9'); \
                 window.__search = u.search; \
                 window.__href = u.href; \
                 window.__z = u.searchParams.get('z');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__z").expect("valid source"),
            ScriptValue::String("9".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__search").expect("valid source"),
            ScriptValue::String("?x=1&z=9".to_owned()),
            "the mutation writes back onto the URL's query (the live shape)"
        );
        assert_eq!(
            engine.evaluate("window.__href").expect("valid source"),
            ScriptValue::String("https://example.com/a?x=1&z=9".to_owned())
        );
    }

    #[test]
    fn should_write_back_deleting_all_params_to_an_empty_query() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var u = new URL('https://example.com/a?x=1&y=2'); \
                 u.searchParams.delete('x'); \
                 u.searchParams.delete('y'); \
                 window.__search = u.search; \
                 window.__href = u.href;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__search").expect("valid source"),
            ScriptValue::String(String::new()),
            "an empty list reads the empty search"
        );
        assert_eq!(
            engine.evaluate("window.__href").expect("valid source"),
            ScriptValue::String("https://example.com/a".to_owned()),
            "the serialization drops the `?` once the query is empty"
        );
    }
}
