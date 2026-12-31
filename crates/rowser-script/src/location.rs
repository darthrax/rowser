//! The `location` v0 surface (docs/decisions.md D95, leg 87): the WHATWG
//! `Location` API — the plan §1 JS-APIs floor's `URL`/history family's
//! recorded companion (D94: "the `location` surface is the recorded
//! companion"). The read surface (the component getters + `toString`)
//! reads the current history entry's url through the [`history`] helpers
//! (the D94 observability point — the `pushState`/`replaceState` url
//! update is observable through `location`); the `hash` setter is the
//! same-document mutation (the entry's fragment updates in place + the
//! `hashchange` dispatch over the D57/D61 event model); `assign`/
//! `replace`/`reload` + the `href` setter enqueue one pending navigation
//! request (a single last-write-wins slot) for the app-side drain. Every
//! failure stays fail-closed on the [`ScriptError`](crate::ScriptError)
//! taxonomy — nothing panics, and no vendored-engine type crosses this
//! crate's API. The recorded v0 refinements live in D95.

use boa_engine::{
    Context, JsArgs, JsError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    native_function::NativeFunctionPointer,
    object::{FunctionObjectBuilder, ObjectInitializer, builtins::JsFunction},
    property::Attribute,
};

use rowser_net::Url;

use crate::dom::{native_function, type_error};
use crate::engine::ScriptError;
use crate::{events, history};

/// The global property carrying the `location` instance (`window ===
/// globalThis` — the D58 alias).
const LOCATION_PROPERTY: &str = "location";

/// The hidden marker tagging the realm's location instance (the D91/D76
/// receiver-gate discipline — a borrowed method or a foreign object fails
/// closed).
const MARKER_PROPERTY: &str = "__rowser_script_location";

/// The hidden property carrying the pending navigation request (a string
/// url — the resolved target; absent/`undefined` is the empty slot). One
/// slot, last-write-wins (the v0 shape — a second navigation request in
/// the same task overwrites the first, recorded).
const NAV_PROPERTY: &str = "__rowser_script_location_nav";

/// The seam-error mapping (the D79/D84 bind precedent — a realm-state
/// failure is the engine taxonomy, never a panic).
fn seam_error(error: JsError) -> ScriptError {
    crate::engine::classify(&error)
}

/// Installs the `location` global into a fresh realm. Called from
/// [`JsEngine::new`](crate::JsEngine::new) after `history::install` (the
/// getters read the history stack at access time); fail-closed — a
/// construction failure is a [`ScriptError::Engine`].
pub(crate) fn install(context: &mut Context) -> Result<(), ScriptError> {
    let location = build_location_instance(context).map_err(seam_error)?;
    context
        .global_object()
        .set(
            JsString::from(LOCATION_PROPERTY),
            JsValue::from(location),
            true,
            context,
        )
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    Ok(())
}

impl crate::engine::JsEngine {
    /// Takes the realm's pending navigation request (the app-side drain's
    /// seam — the D75/D79 take precedent: the slot empties). `None` when
    /// no navigation was requested; a malformed slot fails closed.
    pub fn take_navigation_request(&mut self) -> Result<Option<String>, ScriptError> {
        let context = &mut self.context;
        let location = global_location(context)?;
        let pending = location
            .get(JsString::from(NAV_PROPERTY), context)
            .map_err(seam_error)?;
        if pending.is_undefined() || pending.is_null() {
            return Ok(None);
        }
        if !pending.is_string() {
            return Err(ScriptError::Engine(
                "the pending navigation request is malformed".to_owned(),
            ));
        }
        let url = pending
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default();
        location
            .set(
                JsString::from(NAV_PROPERTY),
                JsValue::undefined(),
                true,
                context,
            )
            .map_err(seam_error)?;
        Ok(Some(url))
    }

    /// Whether the realm carries a pending navigation request (the loop's
    /// wake gate — the D75 `has_pending_fetches` sibling).
    pub fn has_pending_navigation(&mut self) -> Result<bool, ScriptError> {
        let context = &mut self.context;
        let location = global_location(context)?;
        let pending = location
            .get(JsString::from(NAV_PROPERTY), context)
            .map_err(seam_error)?;
        Ok(!(pending.is_undefined() || pending.is_null()))
    }
}

/// The realm's `location` global object (fail-closed — a missing global is
/// the engine taxonomy, the D56 class).
fn global_location(context: &mut Context) -> Result<JsObject, ScriptError> {
    context
        .global_object()
        .get(JsString::from(LOCATION_PROPERTY), context)
        .map_err(seam_error)?
        .as_object()
        .ok_or_else(|| ScriptError::Engine("the location global is missing".to_owned()))
}

/// Builds the `location` instance: the marker, the component accessors
/// (the `classList.length` precedent — `href`/`hash` carry setters, the
/// rest are getters-only), `toString`, and the `assign`/`replace`/`reload`
/// methods as own properties (the D91/D93 no-prototype-layer posture,
/// recorded).
fn build_location_instance(context: &mut Context) -> JsResult<JsObject> {
    // The functions are built before the initializer borrows the context
    // mutably (the events.rs `make_event` precedent).
    let href_get = accessor(context, "href", href_get_shim);
    let href_set = accessor(context, "href", href_set_shim);
    let protocol_get = accessor(context, "protocol", protocol_shim);
    let hostname_get = accessor(context, "hostname", hostname_shim);
    let host_get = accessor(context, "host", host_shim);
    let port_get = accessor(context, "port", port_shim);
    let pathname_get = accessor(context, "pathname", pathname_shim);
    let search_get = accessor(context, "search", search_shim);
    let hash_get = accessor(context, "hash", hash_get_shim);
    let hash_set = accessor(context, "hash", hash_set_shim);
    let origin_get = accessor(context, "origin", origin_shim);
    let to_string = native_function(context, "toString", to_string_shim);
    let assign = method(context, "assign", 1, assign_shim);
    let replace = method(context, "replace", 1, replace_shim);
    let reload = method(context, "reload", 0, reload_shim);
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(
            JsString::from(MARKER_PROPERTY),
            JsValue::from(true),
            Attribute::all(),
        )
        .accessor(
            JsString::from("href"),
            Some(href_get),
            Some(href_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("protocol"),
            Some(protocol_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("hostname"),
            Some(hostname_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("host"),
            Some(host_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("port"),
            Some(port_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("pathname"),
            Some(pathname_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("search"),
            Some(search_get),
            None,
            Attribute::all(),
        )
        .accessor(
            JsString::from("hash"),
            Some(hash_get),
            Some(hash_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("origin"),
            Some(origin_get),
            None,
            Attribute::all(),
        )
        .property(JsString::from("toString"), to_string, Attribute::all())
        .property(JsString::from("assign"), assign, Attribute::all())
        .property(JsString::from("replace"), replace, Attribute::all())
        .property(JsString::from("reload"), reload, Attribute::all());
    Ok(initializer.build())
}

/// One accessor function (the `classList` length-getter shape).
fn accessor(context: &mut Context, name: &str, shim: NativeFunctionPointer) -> JsFunction {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(shim))
        .name(name)
        .length(0)
        .build()
}

/// One named native method (the url.rs constructor shape — the declared
/// length rides).
fn method(
    context: &mut Context,
    name: &str,
    length: usize,
    shim: NativeFunctionPointer,
) -> JsFunction {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(shim))
        .name(name)
        .length(length)
        .build()
}

/// The receiver gate (the D91/D76 marker discipline): `this` must be the
/// realm's location instance — a borrowed method or a foreign object is a
/// `TypeError`. `who` names the member in the message.
fn require_location_instance(
    this: &JsValue,
    who: &str,
    context: &mut Context,
) -> JsResult<JsObject> {
    let object = this.as_object().ok_or_else(|| {
        type_error(format!(
            "Failed to execute '{who}' on 'Location': not a Location instance"
        ))
    })?;
    let marker = object.get(JsString::from(MARKER_PROPERTY), context)?;
    if marker.as_boolean() != Some(true) {
        return Err(type_error(format!(
            "Failed to execute '{who}' on 'Location': not a Location instance"
        )));
    }
    Ok(object)
}

/// Reads the current document URL (the history stack's current entry —
/// the D94 observability source). Fail-closed on an empty (unbound) or
/// unparseable url (the D65 posture).
fn read_current_url(context: &mut Context) -> JsResult<Url> {
    let url_text = history::read_current_entry_url(context)?;
    if url_text.is_empty() {
        return Err(type_error(
            "location: the document url is not bound (the realm has no base URL)",
        ));
    }
    Url::parse(&url_text).map_err(|_| type_error("location: the document url is malformed"))
}

/// The navigation-url argument gate + resolution (the D94 `pushState`
/// url-gate shape): a non-string is a `TypeError` (the D90 string-gate
/// posture — no Web IDL ToString coercion, recorded); an absolute url
/// parses through the D65 parser; a relative url resolves against the
/// current entry's url (an empty or unparseable base fails closed). The
/// result is the normalized serialization (the D65 `Display` — the single
/// source).
fn resolve_navigation_url(url: JsValue, who: &str, context: &mut Context) -> JsResult<String> {
    if !url.is_string() {
        return Err(type_error(format!(
            "Failed to execute '{who}' on 'Location': the url must be a string"
        )));
    }
    let text = url
        .as_string()
        .map(|value| value.to_std_string_lossy())
        .unwrap_or_default();
    if let Ok(parsed) = Url::parse(&text) {
        return Ok(parsed.to_string());
    }
    let current = history::read_current_entry_url(context)?;
    if current.is_empty() {
        return Err(type_error(format!(
            "Failed to execute '{who}' on 'Location': the document url is not bound"
        )));
    }
    let base = Url::parse(&current).map_err(|_| {
        type_error(format!(
            "Failed to execute '{who}' on 'Location': the document url is malformed"
        ))
    })?;
    base.resolve(&text)
        .map(|resolved| resolved.to_string())
        .map_err(|_| {
            type_error(format!(
                "Failed to execute '{who}' on 'Location': the url is invalid"
            ))
        })
}

/// Records one pending navigation request (the single last-write-wins
/// slot — a second request in the same task overwrites the first, the v0
/// shape, recorded).
fn enqueue_navigation(location: &JsObject, url: String, context: &mut Context) -> JsResult<()> {
    location.set(
        JsString::from(NAV_PROPERTY),
        JsValue::from(JsString::from(url)),
        true,
        context,
    )?;
    Ok(())
}

/// The `location.href` getter: the full serialization (the D65 `Display`
/// — the single source).
fn href_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    require_location_instance(this, "href", context)?;
    let url = read_current_url(context)?;
    Ok(JsValue::from(JsString::from(url.to_string())))
}

/// The `location.href = url` setter: a navigation request (the browser's
/// shape — assigning `href` navigates, the same as `assign`).
fn href_set_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let location = require_location_instance(this, "href", context)?;
    let url = resolve_navigation_url(args.get_or_undefined(0).clone(), "href", context)?;
    enqueue_navigation(&location, url, context)?;
    Ok(JsValue::undefined())
}

/// The `location.protocol` getter: the scheme with its colon (`"https:"`).
fn protocol_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    require_location_instance(this, "protocol", context)?;
    let url = read_current_url(context)?;
    Ok(JsValue::from(JsString::from(format!("{}:", url.scheme))))
}

/// The `location.hostname` getter: the host without the port.
fn hostname_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    require_location_instance(this, "hostname", context)?;
    let url = read_current_url(context)?;
    Ok(JsValue::from(JsString::from(url.host)))
}

/// The `location.host` getter: the host with the non-default port suffix.
fn host_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    require_location_instance(this, "host", context)?;
    let url = read_current_url(context)?;
    Ok(JsValue::from(JsString::from(format!(
        "{}{}",
        url.host,
        crate::url::port_suffix(&url.scheme, url.port)
    ))))
}

/// The `location.port` getter: the explicit port, `""` when absent or the
/// scheme's default (the browser's shape).
fn port_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    require_location_instance(this, "port", context)?;
    let url = read_current_url(context)?;
    let port = match url.port {
        None => String::new(),
        Some(port) if Some(port) == Url::default_port_for_scheme(&url.scheme) => String::new(),
        Some(port) => port.to_string(),
    };
    Ok(JsValue::from(JsString::from(port)))
}

/// The `location.pathname` getter: the absolute path.
fn pathname_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    require_location_instance(this, "pathname", context)?;
    let url = read_current_url(context)?;
    Ok(JsValue::from(JsString::from(url.path)))
}

/// The `location.search` getter: `"?{query}"` when a non-empty query is
/// present, `""` otherwise (the browser's shape).
fn search_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    require_location_instance(this, "search", context)?;
    let url = read_current_url(context)?;
    let search = match &url.query {
        Some(query) if !query.is_empty() => format!("?{query}"),
        _ => String::new(),
    };
    Ok(JsValue::from(JsString::from(search)))
}

/// The `location.hash` getter: `"#{fragment}"` when a non-empty fragment
/// is present, `""` otherwise (the browser's shape).
fn hash_get_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    require_location_instance(this, "hash", context)?;
    let url = read_current_url(context)?;
    let hash = match &url.fragment {
        Some(fragment) if !fragment.is_empty() => format!("#{fragment}"),
        _ => String::new(),
    };
    Ok(JsValue::from(JsString::from(hash)))
}

/// The `location.hash = value` setter: the same-document mutation — the
/// current entry's fragment updates in place (no new history entry,
/// recorded) and `hashchange` fires over the window target (the D57/D61
/// event model). A leading `#` on the value is stripped (the browser's
/// shape); an empty value clears the fragment. The entry updates before
/// the dispatch (the listener reads the new `location.hash` — the browser
/// shape).
fn hash_set_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    require_location_instance(this, "hash", context)?;
    let value = args.get_or_undefined(0);
    if !value.is_string() {
        return Err(type_error(
            "Failed to execute 'hash' on 'Location': the value must be a string",
        ));
    }
    let text = value
        .as_string()
        .map(|value| value.to_std_string_lossy())
        .unwrap_or_default();
    let current = read_current_url(context)?;
    let stripped = text.strip_prefix('#').unwrap_or(&text);
    let fragment = if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_owned())
    };
    let updated = Url {
        scheme: current.scheme,
        username: current.username,
        password: current.password,
        host: current.host,
        port: current.port,
        path: current.path,
        query: current.query,
        fragment,
    };
    history::set_current_entry_url(context, updated.to_string())?;
    let event = events::make_event(context, "hashchange".to_owned(), false, false, false, None)?;
    let window = context.global_object();
    // Script-originated (the hash setter runs inside the caller's JS frame):
    // the jobs defer to the script task's end (D115).
    events::dispatch_event_object(context, &window, &event, events::DispatchDrain::Deferred)?;
    Ok(JsValue::undefined())
}

/// The `location.origin` getter: the serialized origin or `"null"` for an
/// opaque scheme (the browser's shape).
fn origin_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    require_location_instance(this, "origin", context)?;
    let url = read_current_url(context)?;
    let origin = url.origin().unwrap_or_else(|| "null".to_string());
    Ok(JsValue::from(JsString::from(origin)))
}

/// The `location.toString()` method: the href serialization (the single
/// source — the D65 `Display`).
fn to_string_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    href_get_shim(this, _args, context)
}

/// The `location.assign(url)` method: enqueues a navigation request (the
/// browser shape — `assign` navigates; the push/history-entry distinction
/// flattens in v0 because the realm restarts per navigation, recorded).
fn assign_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    navigate_with_arg(this, args, "assign", context)
}

/// The `location.replace(url)` method: enqueues a navigation request (the
/// browser shape — `replace` navigates without a new history entry; the
/// distinction flattens in v0, recorded).
fn replace_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    navigate_with_arg(this, args, "replace", context)
}

/// The shared `assign`/`replace` navigation path: the url gate +
/// resolution ride [`resolve_navigation_url`], then the request enqueues.
fn navigate_with_arg(
    this: &JsValue,
    args: &[JsValue],
    who: &str,
    context: &mut Context,
) -> JsResult<JsValue> {
    let location = require_location_instance(this, who, context)?;
    let url = resolve_navigation_url(args.get_or_undefined(0).clone(), who, context)?;
    enqueue_navigation(&location, url, context)?;
    Ok(JsValue::undefined())
}

/// The `location.reload()` method: enqueues a navigation request for the
/// current url (the browser shape — reload re-fetches the document; the
/// realm-restart posture means a reload lands like any navigation,
/// recorded).
fn reload_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let location = require_location_instance(this, "reload", context)?;
    let url = read_current_url(context)?;
    enqueue_navigation(&location, url.to_string(), context)?;
    Ok(JsValue::undefined())
}

#[cfg(test)]
mod tests {
    use crate::engine::{JsEngine, ScriptError, ScriptValue};
    use rowser_net::Url;

    fn engine() -> JsEngine {
        JsEngine::new().expect("the engine builds")
    }

    fn bound_engine(url: &str) -> JsEngine {
        let mut engine = engine();
        let parsed = Url::parse(url).expect("the test url parses");
        engine
            .bind_history(Some(&parsed))
            .expect("the binding resolves");
        engine
    }

    fn flag(engine: &mut JsEngine, name: &str) -> ScriptValue {
        engine
            .evaluate(&format!("window.{name}"))
            .expect("valid source")
    }

    #[test]
    fn should_expose_the_v0_surface() {
        let mut engine = engine();
        engine
            .evaluate(
                "window.__typeof = typeof location; \
                 window.__identity = window.location === location;",
            )
            .expect("valid source");
        assert_eq!(
            flag(&mut engine, "__typeof"),
            ScriptValue::String("object".to_owned())
        );
        assert_eq!(
            flag(&mut engine, "__identity"),
            ScriptValue::Boolean(true),
            "location is the window property (window === globalThis — the D58 alias)"
        );
    }

    #[test]
    fn should_read_the_document_url_components() {
        let mut engine = bound_engine("http://a.com/dir/page?q=1#frag");
        engine
            .evaluate(
                "window.__href = location.href; \
                 window.__protocol = location.protocol; \
                 window.__hostname = location.hostname; \
                 window.__host = location.host; \
                 window.__port = location.port; \
                 window.__pathname = location.pathname; \
                 window.__search = location.search; \
                 window.__hash = location.hash; \
                 window.__origin = location.origin; \
                 window.__string = location.toString();",
            )
            .expect("valid source");
        assert_eq!(
            flag(&mut engine, "__href"),
            ScriptValue::String("http://a.com/dir/page?q=1#frag".to_owned())
        );
        assert_eq!(
            flag(&mut engine, "__protocol"),
            ScriptValue::String("http:".to_owned())
        );
        assert_eq!(
            flag(&mut engine, "__hostname"),
            ScriptValue::String("a.com".to_owned())
        );
        assert_eq!(
            flag(&mut engine, "__host"),
            ScriptValue::String("a.com".to_owned())
        );
        assert_eq!(
            flag(&mut engine, "__port"),
            ScriptValue::String(String::new()),
            "the default (absent) port reads the empty string"
        );
        assert_eq!(
            flag(&mut engine, "__pathname"),
            ScriptValue::String("/dir/page".to_owned())
        );
        assert_eq!(
            flag(&mut engine, "__search"),
            ScriptValue::String("?q=1".to_owned())
        );
        assert_eq!(
            flag(&mut engine, "__hash"),
            ScriptValue::String("#frag".to_owned())
        );
        assert_eq!(
            flag(&mut engine, "__origin"),
            ScriptValue::String("http://a.com".to_owned())
        );
        assert_eq!(
            flag(&mut engine, "__string"),
            ScriptValue::String("http://a.com/dir/page?q=1#frag".to_owned()),
            "toString rides the href serialization (the single source)"
        );
    }

    #[test]
    fn should_observe_push_state_url_updates() {
        let mut engine = bound_engine("http://a.com/dir/page");
        engine
            .evaluate(
                "history.pushState(null, '', 'http://b.com/x'); \
                 window.__href = location.href;",
            )
            .expect("valid source");
        assert_eq!(
            flag(&mut engine, "__href"),
            ScriptValue::String("http://b.com/x".to_owned()),
            "the pushState url update is observable through location (the D94 recorded companion)"
        );
    }

    #[test]
    fn should_set_hash_and_fire_hashchange() {
        let mut engine = bound_engine("http://a.com/dir/page");
        engine
            .evaluate(
                "window.__fired = 'none'; \
                 window.addEventListener('hashchange', function () { \
                     window.__fired = 'fired'; \
                 }); \
                 location.hash = 'new'; \
                 window.__hash = location.hash; \
                 window.__after = window.__fired;",
            )
            .expect("valid source");
        assert_eq!(
            flag(&mut engine, "__hash"),
            ScriptValue::String("#new".to_owned()),
            "the fragment reads back with the leading '#'"
        );
        assert_eq!(
            flag(&mut engine, "__after"),
            ScriptValue::String("fired".to_owned()),
            "the same-document mutation fires hashchange over the window target"
        );
    }

    #[test]
    fn should_enqueue_a_navigation_request_on_assign() {
        let mut engine = bound_engine("http://a.com/dir/page");
        engine
            .evaluate("location.assign('next.html');")
            .expect("valid source");
        let pending = engine.take_navigation_request().expect("the seam reads");
        assert_eq!(
            pending.as_deref(),
            Some("http://a.com/dir/next.html"),
            "the relative url resolves against the bound document URL"
        );
        assert_eq!(
            engine.take_navigation_request().expect("the seam reads"),
            None,
            "the take empties the slot"
        );
    }

    #[test]
    fn should_enqueue_on_replace_reload_and_href_setter() {
        let mut engine = bound_engine("http://a.com/dir/page");
        engine
            .evaluate("location.replace('other.html');")
            .expect("valid source");
        assert_eq!(
            engine
                .take_navigation_request()
                .expect("the seam reads")
                .as_deref(),
            Some("http://a.com/dir/other.html"),
            "replace enqueues the resolved url (the push/replace distinction flattens in v0)"
        );
        engine.evaluate("location.reload();").expect("valid source");
        assert_eq!(
            engine
                .take_navigation_request()
                .expect("the seam reads")
                .as_deref(),
            Some("http://a.com/dir/page"),
            "reload enqueues the current url"
        );
        engine
            .evaluate("location.href = 'third.html';")
            .expect("valid source");
        assert_eq!(
            engine
                .take_navigation_request()
                .expect("the seam reads")
                .as_deref(),
            Some("http://a.com/dir/third.html"),
            "the href setter enqueues the resolved url"
        );
    }

    #[test]
    fn should_fail_closed_on_a_detached_method() {
        // The D56 tamper class: a borrowed method loses its receiver, so
        // the marker gate fails closed rather than failing the call.
        for source in [
            "var f = location.assign; f('x');",
            "var r = location.reload; r();",
        ] {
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
    fn should_fail_closed_on_a_non_string_url() {
        // The D90 string-gate shape — no Web IDL ToString coercion.
        for source in [
            "location.assign(42);",
            "location.assign(true);",
            "location.assign({});",
            "location.href = 42;",
            "location.hash = 42;",
        ] {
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
    fn should_fail_closed_on_an_unbound_realm_read() {
        // The unbound realm's seed url is empty — there is no document
        // URL to read, so the read fails closed (the D65 posture).
        for source in [
            "location.href;",
            "location.protocol;",
            "location.hash = 'x';",
            "location.assign('x');",
        ] {
            let mut engine = engine();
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
    fn should_fail_closed_on_a_tampered_marker() {
        let mut engine = bound_engine("http://a.com/");
        let error = engine
            .evaluate("location.__rowser_script_location = false; location.href;")
            .expect_err("a tampered marker fails the read closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }
}
