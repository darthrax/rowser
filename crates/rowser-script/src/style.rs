//! The `element.style` surface (CSSStyleDeclaration v0) over the DOM bridge
//! (docs/decisions.md D102, leg 94).
//!
//! Every element carries one stable `style` object (the browser's identity
//! shape, the D78 classList precedent): `cssText`/`getPropertyValue`/
//! `setProperty`/`removeProperty`/`getPropertyPriority`/`item`/`length`/
//! `toString` read and write the reflected `style` attribute through the
//! DOM bridge's attribute state. The declaration syntax is the D88 inline
//! tier's single source — `rowser_css::parse_declaration_list` — so the
//! surface and the cascade agree on one declaration model (names lowercased,
//! values raw, the D87 `!important` flag). The method shims are safe function
//! pointers (the workspace denies `unsafe_code`, so they capture no state);
//! the object carries its element through a hidden property, and a borrowed
//! or malformed receiver fails closed through the same state gate as every
//! other node reader (the D56/D76 discipline).
//!
//! A write lands on the `style` attribute, so the D83 snapshot tick mirrors
//! it into the layout document at the next tick (the D88 recorded
//! mutation-visibility posture) — no layout-side wiring rides here.

use boa_engine::{
    Context, JsArgs, JsObject, JsResult, JsString, JsValue, object::ObjectInitializer,
    property::Attribute,
};
use rowser_css::Declaration;

use crate::dom::{
    KIND_ELEMENT, native_function, node_state, require_element, require_string, state_attrs,
    state_kind, type_error,
};

/// The per-element hidden property carrying its `style` object. The
/// accessor returns one stable object per element (the browser shape);
/// page script could inspect or tamper with it — the recorded D56 class.
pub(crate) const STYLE_PROPERTY: &str = "__rowser_script_style";

/// The `style` object's hidden back-reference to its element. The method
/// shims are function pointers (the workspace denies `unsafe_code`, so they
/// capture no state), so the object carries the element it was built for.
const STYLE_ELEMENT_PROPERTY: &str = "__rowser_script_style_element";

/// Builds one element's `style` object: the hidden element back-reference
/// and the CSSStyleDeclaration v0 surface. The object is built once per
/// element and cached under [`STYLE_PROPERTY`], so `el.style === el.style`
/// holds (the browser shape, the D78 classList precedent).
pub(crate) fn build_style(context: &mut Context, element: JsObject) -> JsResult<JsObject> {
    let get_property_value =
        native_function(context, "getPropertyValue", style_get_property_value_shim);
    let set_property = native_function(context, "setProperty", style_set_property_shim);
    let remove_property = native_function(context, "removeProperty", style_remove_property_shim);
    let get_property_priority = native_function(
        context,
        "getPropertyPriority",
        style_get_property_priority_shim,
    );
    let item = native_function(context, "item", style_item_shim);
    let to_string = native_function(context, "toString", style_to_string_shim);
    let css_text_get = native_function(context, "cssText", style_css_text_get_shim);
    let css_text_set = native_function(context, "cssText", style_css_text_set_shim);
    let length_get = native_function(context, "length", style_length_get_shim);
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(
            JsString::from(STYLE_ELEMENT_PROPERTY),
            element,
            Attribute::all(),
        )
        .property(
            JsString::from("getPropertyValue"),
            get_property_value,
            Attribute::all(),
        )
        .property(
            JsString::from("setProperty"),
            set_property,
            Attribute::all(),
        )
        .property(
            JsString::from("removeProperty"),
            remove_property,
            Attribute::all(),
        )
        .property(
            JsString::from("getPropertyPriority"),
            get_property_priority,
            Attribute::all(),
        )
        .property(JsString::from("item"), item, Attribute::all())
        .property(JsString::from("toString"), to_string, Attribute::all())
        .accessor(
            JsString::from("cssText"),
            Some(css_text_get),
            Some(css_text_set),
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

/// The `element.style` getter: the element's stable style object.
/// Fail-closed on a non-element target (the browser shape) and on a
/// missing/malformed cached object (the D56 tamper class).
pub(crate) fn style_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_element(this, context, "style")?;
    let value = element.get(JsString::from(STYLE_PROPERTY), context)?;
    value
        .as_object()
        .map(JsValue::from)
        .ok_or_else(|| type_error("the element's style object is malformed"))
}

/// Resolves the element a `style` method was borrowed onto. The method
/// shims carry no captured state, so the object's hidden back-reference is
/// the identity; a foreign or malformed receiver fails closed (the
/// D56/D76 receiver-marker discipline — the D78 classList sibling).
fn require_style_element(this: &JsValue, context: &mut Context, who: &str) -> JsResult<JsObject> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error(format!("{who} called without a style object")))?;
    let value = object.get(JsString::from(STYLE_ELEMENT_PROPERTY), context)?;
    let element = value
        .as_object()
        .ok_or_else(|| type_error(format!("{who} was called on an object that is not a style")))?;
    // The back-reference is element-shaped DOM state; a tampered value
    // fails through the same state gate as every other node reader.
    let state = node_state(&element, context)?;
    if state_kind(&state, context)? != KIND_ELEMENT {
        return Err(type_error(format!("{who} expects an element's style")));
    }
    Ok(element)
}

/// Reads and validates one property-name argument: a string that is not
/// empty after trimming, normalized to the parser's name model (trimmed +
/// ASCII-lowercased — CSS property names are case-insensitive). The
/// uniform v0 gate: a non-string or an empty name is a `TypeError` (the
/// D90 string-gate shape — no Web IDL coercion; the browser's per-method
/// empty-name nuances are recorded refinements).
fn require_property_name(value: &JsValue, who: &str) -> JsResult<String> {
    let name = require_string(value, who)?;
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(type_error(format!(
            "{who} expects a non-empty property name"
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

/// Reads and validates one property-value argument: a string trimmed to
/// the parser's value model (the D90 string-gate shape; the browser's
/// ToString coercion is a recorded refinement).
fn require_property_value(value: &JsValue, who: &str) -> JsResult<String> {
    Ok(require_string(value, who)?.trim().to_owned())
}

/// Reads the optional `priority` argument of `setProperty`: absent is
/// normal; present it must be a string (the D90 string-gate shape), and
/// only the ASCII case-insensitive `important` keyword (the D87 detection
/// posture) marks the declaration important — any other value stays
/// normal (recorded).
fn read_priority(value: &JsValue, who: &str) -> JsResult<bool> {
    if value.is_undefined() {
        return Ok(false);
    }
    let text = require_string(value, who)?;
    Ok(text.eq_ignore_ascii_case("important"))
}

/// Reads the element's `style` attribute value verbatim: absent is the
/// empty string; a malformed (non-string) value fails closed (the D56
/// tamper class — the D78 classList sibling).
fn read_style_attribute(element: &JsObject, context: &mut Context) -> JsResult<String> {
    let state = node_state(element, context)?;
    let attrs = state_attrs(&state, context)?;
    let value = attrs.get(JsString::from("style"), context)?;
    if value.is_undefined() {
        return Ok(String::new());
    }
    if !value.is_string() {
        return Err(type_error("the style attribute value is malformed"));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// Reads the element's declarations through the D88 inline tier's single
/// source — `rowser_css::parse_declaration_list` — so the surface and the
/// cascade agree on one declaration model (names lowercased, values raw,
/// the D87 `!important` flag).
fn style_declarations(element: &JsObject, context: &mut Context) -> JsResult<Vec<Declaration>> {
    Ok(rowser_css::parse_declaration_list(&read_style_attribute(
        element, context,
    )?))
}

/// Serializes declarations back onto the `style` attribute: `name: value`
/// per declaration (the D87 ` !important` suffix when flagged), `"; "`
/// joined, no trailing separator (the v0 shape — recorded).
fn serialize_declarations(declarations: &[Declaration]) -> String {
    declarations
        .iter()
        .map(|declaration| {
            let mut text = format!("{}: {}", declaration.name, declaration.value);
            if declaration.important {
                text.push_str(" !important");
            }
            text
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Writes declarations back as the `style` attribute (the single source —
/// every mutation serializes once, the D78 classList posture).
fn write_style_declarations(
    element: &JsObject,
    declarations: &[Declaration],
    context: &mut Context,
) -> JsResult<()> {
    let state = node_state(element, context)?;
    let attrs = state_attrs(&state, context)?;
    attrs.set(
        JsString::from("style"),
        JsString::from(serialize_declarations(declarations)),
        true,
        context,
    )?;
    Ok(())
}

/// The `style.getPropertyValue(property)` method: the value of the last
/// declaration matching the normalized name (the cascade shape — later
/// duplicates win), or the empty string when absent.
fn style_get_property_value_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_style_element(this, context, "getPropertyValue")?;
    let name = require_property_name(args.get_or_undefined(0), "getPropertyValue")?;
    let declarations = style_declarations(&element, context)?;
    let value = declarations
        .iter()
        .rev()
        .find(|declaration| declaration.name == name)
        .map(|declaration| declaration.value.clone())
        .unwrap_or_default();
    Ok(JsValue::from(JsString::from(value)))
}

/// The `style.setProperty(property, value[, priority])` method: an empty
/// value removes every match (the browser's delete shape — a no-op when
/// nothing matches); otherwise the first match is replaced in place (later
/// duplicates drop) or the declaration appends when absent. The optional
/// priority rides the D87 important flag. Always serializes once on a
/// mutation.
fn style_set_property_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_style_element(this, context, "setProperty")?;
    let name = require_property_name(args.get_or_undefined(0), "setProperty")?;
    let value = require_property_value(args.get_or_undefined(1), "setProperty")?;
    let important = read_priority(args.get_or_undefined(2), "setProperty")?;
    let declarations = style_declarations(&element, context)?;
    if value.is_empty() {
        let before = declarations.len();
        let retained: Vec<Declaration> = declarations
            .into_iter()
            .filter(|declaration| declaration.name != name)
            .collect();
        if retained.len() != before {
            write_style_declarations(&element, &retained, context)?;
        }
        return Ok(JsValue::undefined());
    }
    let mut next = Vec::with_capacity(declarations.len() + 1);
    let mut placed = false;
    for declaration in &declarations {
        if declaration.name == name {
            if !placed {
                next.push(Declaration {
                    name: name.clone(),
                    value: value.clone(),
                    important,
                });
                placed = true;
            }
            // Later duplicates drop (the replace-all shape).
        } else {
            next.push(declaration.clone());
        }
    }
    if !placed {
        next.push(Declaration {
            name,
            value,
            important,
        });
    }
    write_style_declarations(&element, &next, context)?;
    Ok(JsValue::undefined())
}

/// The `style.removeProperty(property)` method: drops every declaration
/// matching the normalized name and returns the last removed value (the
/// empty string when nothing matched — a no-op that creates no attribute).
fn style_remove_property_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_style_element(this, context, "removeProperty")?;
    let name = require_property_name(args.get_or_undefined(0), "removeProperty")?;
    let declarations = style_declarations(&element, context)?;
    let removed = declarations
        .iter()
        .rev()
        .find(|declaration| declaration.name == name)
        .map(|declaration| declaration.value.clone());
    if removed.is_some() {
        let retained: Vec<Declaration> = declarations
            .into_iter()
            .filter(|declaration| declaration.name != name)
            .collect();
        write_style_declarations(&element, &retained, context)?;
    }
    Ok(JsValue::from(JsString::from(removed.unwrap_or_default())))
}

/// The `style.getPropertyPriority(property)` method: `"important"` when
/// the last matching declaration carries the D87 flag, otherwise the empty
/// string.
fn style_get_property_priority_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_style_element(this, context, "getPropertyPriority")?;
    let name = require_property_name(args.get_or_undefined(0), "getPropertyPriority")?;
    let declarations = style_declarations(&element, context)?;
    let important = declarations
        .iter()
        .rev()
        .find(|declaration| declaration.name == name)
        .is_some_and(|declaration| declaration.important);
    Ok(JsValue::from(JsString::from(if important {
        "important"
    } else {
        ""
    })))
}

/// The `style.item(index)` method: the declaration name at `index`
/// (already lowercased by the parser), or `null` past the end. Fail-closed
/// on a non-numeric or negative index (the v0 index gate — the D78
/// classList sibling; the browser's ToUint32 coercion is a recorded
/// refinement).
fn style_item_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let element = require_style_element(this, context, "item")?;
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
    let declarations = style_declarations(&element, context)?;
    Ok(match declarations.get(index as usize) {
        Some(declaration) => JsValue::from(JsString::from(declaration.name.clone())),
        None => JsValue::null(),
    })
}

/// The `style.toString()` method: the cssText value (the browser shape).
fn style_to_string_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_style_element(this, context, "toString")?;
    Ok(JsValue::from(JsString::from(read_style_attribute(
        &element, context,
    )?)))
}

/// The `style.cssText` getter: the style attribute value verbatim (the
/// recorded shape — no read normalization; a mutation re-serializes the
/// parsed list canonically).
fn style_css_text_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_style_element(this, context, "cssText")?;
    Ok(JsValue::from(JsString::from(read_style_attribute(
        &element, context,
    )?)))
}

/// The `style.cssText` setter: writes the attribute value as-is (the
/// recorded shape — no parse normalization on set; reads parse it on
/// demand). Fail-closed on a non-string (the D90 string-gate shape — no
/// Web IDL coercion).
fn style_css_text_set_shim(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_style_element(this, context, "cssText")?;
    let value = require_string(args.get_or_undefined(0), "cssText")?;
    let state = node_state(&element, context)?;
    let attrs = state_attrs(&state, context)?;
    attrs.set(
        JsString::from("style"),
        JsValue::from(JsString::from(value)),
        true,
        context,
    )?;
    Ok(JsValue::undefined())
}

/// The `style.length` getter: the number of declarations.
fn style_length_get_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let element = require_style_element(this, context, "length")?;
    Ok(JsValue::from(
        style_declarations(&element, context)?.len() as u32
    ))
}

#[cfg(test)]
mod tests {
    use crate::{JsEngine, ScriptError, engine::ScriptValue};

    #[test]
    fn should_return_one_stable_style_object_per_element() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     var other = document.createElement('div'); \
                     typeof el.style + ',' + (el.style === el.style) + ',' \
                         + (el.style === other.style)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("object,true,false".to_owned()),
            "the style accessor returns one stable object per element"
        );
    }

    #[test]
    fn should_read_the_style_attribute_as_css_text() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('style', 'color: red'); \
                     el.style.cssText + '|' + el.style.toString() + '|' + \
                         document.createElement('div').style.cssText"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("color: red|color: red|".to_owned()),
            "cssText reads the style attribute verbatim; an absent attribute is empty"
        );
    }

    #[test]
    fn should_match_property_names_case_insensitively_and_keep_value_case() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('style', 'COLOR: ReD'); \
                     el.style.getPropertyValue('color') + ',' + \
                         el.style.getPropertyValue('COLOR') + ',' + \
                         el.style.getPropertyValue('missing')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("ReD,ReD,".to_owned()),
            "the property-name lookup is case-insensitive (the parser lowercases \
             names); the value keeps its case; a missing name reads empty"
        );
    }

    #[test]
    fn should_read_the_last_duplicate_declaration() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('style', 'color: red; color: blue'); \
                     el.style.getPropertyValue('color')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("blue".to_owned()),
            "duplicate declarations read last-wins (the cascade shape)"
        );
    }

    #[test]
    fn should_append_a_declaration_with_set_property() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.style.setProperty('color', 'red'); \
                     el.getAttribute('style') + '|' + el.style.getPropertyValue('color') + '|' + \
                         el.style.length"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("color: red|red|1".to_owned()),
            "setProperty on an empty surface appends one serialized declaration"
        );
    }

    #[test]
    fn should_replace_in_place_and_drop_later_duplicates() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var a = document.createElement('div'); \
                     a.setAttribute('style', 'color: red; margin: 0'); \
                     a.style.setProperty('color', 'blue'); \
                     var b = document.createElement('div'); \
                     b.setAttribute('style', 'color: red; color: blue'); \
                     b.style.setProperty('color', 'green'); \
                     a.getAttribute('style') + '|' + b.getAttribute('style') + '|' + b.style.length"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("color: blue; margin: 0|color: green|1".to_owned()),
            "setProperty replaces the first match in place (later duplicates drop)"
        );
    }

    #[test]
    fn should_honor_the_important_priority_argument() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.style.setProperty('color', 'red', 'important'); \
                     el.style.setProperty('margin', '0', 'IMPORTANT'); \
                     el.style.setProperty('padding', '0', 'weird'); \
                     el.style.setProperty('border', '0'); \
                     el.getAttribute('style') + '|' + \
                         el.style.getPropertyPriority('color') + '|' + \
                         el.style.getPropertyPriority('padding') + '|' + \
                         el.style.getPropertyPriority('border')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String(
                "color: red !important; margin: 0 !important; padding: 0; border: 0|important||"
                    .to_owned(),
            ),
            "the priority argument rides the D87 important flag (case-insensitive \
             keyword; other values stay normal; an absent priority is normal)"
        );
    }

    #[test]
    fn should_remove_a_declaration_with_an_empty_value() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('style', 'color: red; margin: 0'); \
                     el.style.setProperty('color', ''); \
                     var gone = el.getAttribute('style') + '|' + el.style.getPropertyValue('color'); \
                     el.style.setProperty('missing', ''); \
                     gone + '|' + el.getAttribute('style')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("margin: 0||margin: 0".to_owned()),
            "an empty value removes every match (the browser's delete shape); \
             an unmatched empty value is a no-op write"
        );
    }

    #[test]
    fn should_remove_every_match_with_remove_property() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('style', 'color: red; margin: 0; color: blue'); \
                     var removed = el.style.removeProperty('color'); \
                     var after = el.getAttribute('style'); \
                     var again = el.style.removeProperty('color'); \
                     var bare = document.createElement('div'); \
                     var bare_removed = bare.style.removeProperty('color'); \
                     removed + '|' + after + '|' + again + '|' + bare_removed + '|' + \
                         (bare.getAttribute('style') === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("blue|margin: 0|||true".to_owned()),
            "removeProperty drops every match and returns the last removed value; \
             an absent match is a no-op that creates no attribute"
        );
    }

    #[test]
    fn should_index_declarations_with_item_and_length() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.setAttribute('style', 'color: red; margin: 0'); \
                     el.style.length + ',' + el.style.item(0) + ',' + el.style.item(1) + ',' + \
                         (el.style.item(2) === null)"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("2,color,margin,true".to_owned()),
            "item indexes the declaration list positionally; past the end is null"
        );
    }

    #[test]
    fn should_write_css_text_as_the_attribute_value() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.style.cssText = 'color: red; background: blue'; \
                     var raw = el.getAttribute('style'); \
                     var read = el.style.getPropertyValue('background'); \
                     el.style.cssText = ''; \
                     raw + '|' + read + '|' + el.getAttribute('style')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("color: red; background: blue|blue|".to_owned()),
            "the cssText setter writes the attribute value as-is; reads parse it"
        );
    }

    #[test]
    fn should_keep_style_attributes_independent_per_element() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var a = document.createElement('div'); \
                     var b = document.createElement('div'); \
                     a.style.setProperty('color', 'red'); \
                     var b_read = b.style.getPropertyValue('color'); \
                     b.style.setProperty('margin', '0'); \
                     a.getAttribute('style') + '|' + b_read + '|' + b.getAttribute('style')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("color: red||margin: 0".to_owned()),
            "each element's style object rides its own attribute state"
        );
    }

    #[test]
    fn should_lowercase_the_written_property_name() {
        let mut engine = JsEngine::new().expect("the engine builds");
        assert_eq!(
            engine
                .evaluate(
                    "var el = document.createElement('div'); \
                     el.style.setProperty('COLOR', 'ReD'); \
                     el.getAttribute('style')"
                )
                .expect("valid source evaluates"),
            ScriptValue::String("color: ReD".to_owned()),
            "the written name is lowercased (the parser's name model); the value keeps its case"
        );
    }

    #[test]
    fn should_fail_closed_on_non_string_style_arguments() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "var el = document.createElement('div'); el.style.setProperty(42, 'x');",
            "var el = document.createElement('div'); el.style.setProperty('color', 42);",
            "var el = document.createElement('div'); el.style.setProperty('color', 'x', 42);",
            "var el = document.createElement('div'); el.style.getPropertyValue(42);",
            "var el = document.createElement('div'); el.style.removeProperty(42);",
            "var el = document.createElement('div'); el.style.cssText = 42;",
        ] {
            let error = engine
                .evaluate(source)
                .expect_err("a non-string argument fails closed");
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "expected a runtime error for {source}, got {error:?}"
            );
        }
    }

    #[test]
    fn should_fail_closed_on_an_empty_property_name() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "var el = document.createElement('div'); el.style.setProperty('', 'x');",
            "var el = document.createElement('div'); el.style.setProperty('   ', 'x');",
            "var el = document.createElement('div'); el.style.getPropertyValue('');",
            "var el = document.createElement('div'); el.style.removeProperty('');",
        ] {
            let error = engine
                .evaluate(source)
                .expect_err("an empty property name fails closed");
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "expected a runtime error for {source}, got {error:?}"
            );
        }
    }

    #[test]
    fn should_fail_closed_when_a_style_method_is_borrowed_off_its_object() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var el = document.createElement('div'); \
                 el.style.setProperty.call({}, 'color', 'red')",
            )
            .expect_err("a borrowed style method fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate(
                "var el = document.createElement('div'); \
                 el.style.getPropertyValue.call(42, 'color')",
            )
            .expect_err("a non-object receiver fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_on_a_malformed_style_attribute_value() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate(
                "var el = document.createElement('div'); \
                 el.__rowser_script_dom.attrs.style = 42; \
                 el.style.getPropertyValue('color');",
            )
            .expect_err("a tampered attribute value fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
        let error = engine
            .evaluate(
                "var el = document.createElement('div'); \
                 el.__rowser_script_dom.attrs.style = 42; \
                 el.style.cssText;",
            )
            .expect_err("a tampered attribute value fails closed on the cssText read");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }
}
