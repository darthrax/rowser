//! The `element.classList` surface (DOMTokenList v0) over the DOM bridge
//! (docs/decisions.md D78, leg 70).
//!
//! Every element carries one stable `classList` object (the browser's
//! identity shape): `add`/`remove`/`toggle`/`contains`/`replace`/`item`/
//! `toString`/`length` read and write the reflected `class` attribute
//! through the DOM bridge's attribute state. The method shims are safe
//! function pointers (the workspace denies `unsafe_code`, so they capture no
//! state); the list object carries its element through a hidden property,
//! and a borrowed or malformed receiver fails closed through the same
//! state gate as every other node reader (the D56/D76 discipline).
//!
//! Token validation follows the DOMTokenList shape: a non-empty string with
//! no ASCII whitespace — an invalid token is the browser's `SyntaxError`
//! (a non-string argument stays a `TypeError` at the Web IDL gate). Every
//! mutation serializes the token list once, so `className` and the
//! `class` attribute stay the single source of truth.

use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue,
    object::ObjectInitializer, property::Attribute,
};

use crate::dom::{
    KIND_ELEMENT, native_function, node_state, require_element, require_string, state_attrs,
    state_kind, type_error,
};

/// The per-element hidden property carrying its `classList` object. The
/// accessor returns one stable object per element (the browser shape);
/// page script could inspect or tamper with it — the recorded D56 class.
pub(crate) const CLASS_LIST_PROPERTY: &str = "__rowser_script_class_list";

/// The `classList` object's hidden back-reference to its element. The
/// method shims are function pointers (the workspace denies `unsafe_code`,
/// so they capture no state), so the list object carries the element it
/// was built for.
const TOKEN_LIST_ELEMENT_PROPERTY: &str = "__rowser_script_token_list_element";

/// Builds one element's `classList` object: the hidden element
/// back-reference, the DOMTokenList method surface, and the live `length`
/// accessor. The object is built once per element and cached under
/// [`CLASS_LIST_PROPERTY`], so `el.classList === el.classList` holds (the
/// browser shape).
pub(crate) fn build_class_list(context: &mut Context, element: JsObject) -> JsResult<JsObject> {
    let add = native_function(context, "add", class_list_add_shim);
    let remove = native_function(context, "remove", class_list_remove_shim);
    let contains = native_function(context, "contains", class_list_contains_shim);
    let toggle = native_function(context, "toggle", class_list_toggle_shim);
    let item = native_function(context, "item", class_list_item_shim);
    let replace = native_function(context, "replace", class_list_replace_shim);
    let to_string = native_function(context, "toString", class_list_to_string_shim);
    let length_get = native_function(context, "length", class_list_length_get_shim);
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(
            JsString::from(TOKEN_LIST_ELEMENT_PROPERTY),
            element,
            Attribute::all(),
        )
        .property(JsString::from("add"), add, Attribute::all())
        .property(JsString::from("remove"), remove, Attribute::all())
        .property(JsString::from("contains"), contains, Attribute::all())
        .property(JsString::from("toggle"), toggle, Attribute::all())
        .property(JsString::from("item"), item, Attribute::all())
        .property(JsString::from("replace"), replace, Attribute::all())
        .property(JsString::from("toString"), to_string, Attribute::all())
        .accessor(
            JsString::from("length"),
            Some(length_get),
            None,
            Attribute::all(),
        );
    Ok(initializer.build())
}

/// The `element.classList` getter: the element's stable classList object.
/// Fail-closed on a non-element target (the browser shape) and on a
/// missing/malformed cached list (the D56 tamper class).
pub(crate) fn class_list_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_element(this, context, "classList")?;
    let value = element.get(JsString::from(CLASS_LIST_PROPERTY), context)?;
    value
        .as_object()
        .map(JsValue::from)
        .ok_or_else(|| type_error("the element's classList object is malformed"))
}

/// Resolves the element a `classList` method was borrowed onto. The method
/// shims carry no captured state, so the list object's hidden
/// back-reference is the identity; a foreign or malformed receiver fails
/// closed (the D56/D76 receiver-marker discipline).
fn require_token_list_element(
    this: &JsValue,
    context: &mut Context,
    who: &str,
) -> JsResult<JsObject> {
    let list = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without a classList object")))?;
    let value = list.get(JsString::from(TOKEN_LIST_ELEMENT_PROPERTY), context)?;
    let element = value.as_object().ok_or_else(|| {
        type_error(format!(
            "{who} was called on an object that is not a classList"
        ))
    })?;
    // The back-reference is element-shaped DOM state; a tampered value
    // fails through the same state gate as every other node reader.
    let state = node_state(&element, context)?;
    if state_kind(&state, context)? != KIND_ELEMENT {
        return Err(type_error(format!("{who} expects an element's classList")));
    }
    Ok(element)
}

/// Reads and validates one classList token argument. The browser's token
/// rules: a non-empty string carrying no ASCII whitespace; anything else
/// is the DOMTokenList `SyntaxError` shape (the non-string case stays a
/// `TypeError` through [`require_string`], the Web IDL argument gate).
fn require_class_token(value: &JsValue, who: &str) -> JsResult<String> {
    let token = require_string(value, who)?;
    if token.is_empty()
        || token
            .chars()
            .any(|character| character.is_ascii_whitespace())
    {
        return Err(JsError::from_native(JsNativeError::syntax().with_message(
            format!("failed to execute '{who}': the token is empty or contains ASCII whitespace"),
        )));
    }
    Ok(token)
}

/// Reads the element's current class tokens: the `class` attribute split
/// on ASCII whitespace, empties dropped. An absent attribute is the empty
/// list; a malformed (non-string) attribute value fails closed.
fn class_list_tokens(element: &JsObject, context: &mut Context) -> JsResult<Vec<String>> {
    let state = node_state(element, context)?;
    let attrs = state_attrs(&state, context)?;
    let value = attrs.get(JsString::from("class"), context)?;
    if value.is_undefined() {
        return Ok(Vec::new());
    }
    if !value.is_string() {
        return Err(type_error("the class attribute value is malformed"));
    }
    let text = value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default();
    Ok(text
        .split(|character: char| character.is_ascii_whitespace())
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Writes the element's class tokens back as the `class` attribute (single
/// spaces — the serialization shape the reflected `className` reads).
fn write_class_list_tokens(
    element: &JsObject,
    tokens: &[String],
    context: &mut Context,
) -> JsResult<()> {
    let state = node_state(element, context)?;
    let attrs = state_attrs(&state, context)?;
    attrs.set(
        JsString::from("class"),
        JsString::from(tokens.join(" ")),
        true,
        context,
    )?;
    Ok(())
}

/// The `classList.add(...tokens)` method: adds every valid token that is
/// not already present (duplicates are no-ops), then serializes once. No
/// arguments is a no-op; an invalid token throws before any write.
fn class_list_add_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_token_list_element(this, context, "add")?;
    let mut tokens = class_list_tokens(&element, context)?;
    let mut added = false;
    for index in 0..args.len() {
        let token = require_class_token(args.get_or_undefined(index), "add")?;
        if !tokens.contains(&token) {
            tokens.push(token);
            added = true;
        }
    }
    if added {
        write_class_list_tokens(&element, &tokens, context)?;
    }
    Ok(JsValue::undefined())
}

/// The `classList.remove(...tokens)` method: removes every occurrence of
/// every valid token (an absent token is a no-op), then serializes once.
/// No arguments is a no-op; an invalid token throws before any write.
fn class_list_remove_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_token_list_element(this, context, "remove")?;
    let mut tokens = class_list_tokens(&element, context)?;
    let mut removed = false;
    for index in 0..args.len() {
        let token = require_class_token(args.get_or_undefined(index), "remove")?;
        let before = tokens.len();
        tokens.retain(|candidate| candidate != &token);
        removed |= tokens.len() != before;
    }
    if removed {
        write_class_list_tokens(&element, &tokens, context)?;
    }
    Ok(JsValue::undefined())
}

/// The `classList.contains(token)` method: whether the token is present.
/// Fail-closed on a non-string or invalid token.
fn class_list_contains_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_token_list_element(this, context, "contains")?;
    let token = require_class_token(args.get_or_undefined(0), "contains")?;
    let tokens = class_list_tokens(&element, context)?;
    Ok(JsValue::from(tokens.contains(&token)))
}

/// The `classList.toggle(token[, force])` method: adds the token when it
/// is absent and removes it when present; `force` (a boolean when
/// present) pins the outcome. Returns the resulting presence. Fail-closed
/// on an invalid token or a non-boolean force.
fn class_list_toggle_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_token_list_element(this, context, "toggle")?;
    let token = require_class_token(args.get_or_undefined(0), "toggle")?;
    let force = match args.get_or_undefined(1) {
        value if value.is_undefined() => None,
        value if value.is_boolean() => Some(value.as_boolean().unwrap_or(false)),
        _ => {
            return Err(type_error(
                "toggle's force argument must be a boolean when present",
            ));
        }
    };
    let mut tokens = class_list_tokens(&element, context)?;
    let present = tokens.contains(&token);
    let result = match force {
        None => !present,
        Some(false) => false,
        Some(true) => true,
    };
    if present && !result {
        tokens.retain(|candidate| candidate != &token);
        write_class_list_tokens(&element, &tokens, context)?;
    } else if !present && result {
        tokens.push(token);
        write_class_list_tokens(&element, &tokens, context)?;
    }
    Ok(JsValue::from(result))
}

/// The `classList.item(index)` method: the token at `index`, or `null`
/// past the end. Fail-closed on a non-numeric or negative index (the v0
/// index gate — the browser's ToUint32 coercion is a recorded
/// refinement).
fn class_list_item_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_token_list_element(this, context, "item")?;
    let value = args.get_or_undefined(0);
    if !value.is_number() {
        return Err(type_error("item expects a numeric index"));
    }
    let index = value.as_number().unwrap_or(f64::NAN);
    if !index.is_finite() || index < 0.0 || index > u32::MAX as f64 {
        return Err(type_error(
            "item expects a non-negative finite index within the u32 range",
        ));
    }
    let tokens = class_list_tokens(&element, context)?;
    Ok(match tokens.get(index as usize).cloned() {
        Some(token) => JsValue::from(JsString::from(token)),
        None => JsValue::null(),
    })
}

/// The `classList.replace(oldToken, newToken)` method: replaces the first
/// occurrence of `oldToken` with `newToken` when `oldToken` is present and
/// `newToken` is not; when `newToken` is already present, `oldToken` is
/// simply removed. Returns whether a replacement happened. Fail-closed on
/// invalid tokens.
fn class_list_replace_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_token_list_element(this, context, "replace")?;
    let old_token = require_class_token(args.get_or_undefined(0), "replace")?;
    let new_token = require_class_token(args.get_or_undefined(1), "replace")?;
    let mut tokens = class_list_tokens(&element, context)?;
    let Some(position) = tokens.iter().position(|token| token == &old_token) else {
        return Ok(JsValue::from(false));
    };
    if tokens.contains(&new_token) {
        tokens.remove(position);
    } else {
        tokens[position] = new_token;
    }
    write_class_list_tokens(&element, &tokens, context)?;
    Ok(JsValue::from(true))
}

/// The `classList.toString()` method: the serialized class attribute.
fn class_list_to_string_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_token_list_element(this, context, "toString")?;
    let tokens = class_list_tokens(&element, context)?;
    Ok(JsValue::from(JsString::from(tokens.join(" "))))
}

/// The `classList.length` getter: the number of tokens.
fn class_list_length_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_token_list_element(this, context, "length")?;
    let tokens = class_list_tokens(&element, context)?;
    Ok(JsValue::from(tokens.len() as u32))
}
