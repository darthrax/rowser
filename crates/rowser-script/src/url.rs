//! The `URL` class object v0 (docs/decisions.md D93, leg 85): the
//! WHATWG `URL` surface over the D65 `rowser-net` URL parser — the same
//! fail-closed hierarchical parser the net stack rides (scheme/username/
//! password/host/port/path/query/fragment, normalized at parse time:
//! lowercased scheme and host, absolute path, empty port → none, default
//! port omitted on serialization, the userinfo components percent-
//! encoded — the D123 userinfo shape). The constructor parses the url
//! string (optionally resolved against a base string through the D65
//! relative-reference rules) and the instance exposes the browser's
//! component getters over the parsed parts.
//!
//! The shape follows the D91/D56 hidden-store discipline: the instance
//! carries the parsed components as hidden properties, the getters ride
//! as accessors (the `classList.length` precedent — no setter in v0),
//! `toString` rides as an own property, and every read fails closed on a
//! foreign or tampered receiver (the D56/D76 class — the component
//! readers gate every hidden field). Every failure stays fail-closed on
//! the [`ScriptError`](crate::ScriptError) taxonomy — nothing panics, and
//! no vendored-engine type crosses this crate's API. The recorded v0
//! refinements live in D93.

use boa_engine::{
    Context, JsArgs, JsError, JsObject, JsResult, JsString, JsValue,
    object::{FunctionObjectBuilder, ObjectInitializer, builtins::JsFunction},
    property::Attribute,
};

use rowser_net::Url;

use crate::dom::type_error;
use crate::engine::ScriptError;

/// The hidden property carrying the parsed scheme (a non-empty string —
/// the D56 hidden-state discipline).
const SCHEME_PROPERTY: &str = "__rowser_script_url_scheme";

/// The hidden property carrying the userinfo username (a string — empty
/// when the URL carries no userinfo; the D123 userinfo components ride
/// as always-present strings).
const USERNAME_PROPERTY: &str = "__rowser_script_url_username";

/// The hidden property carrying the userinfo password (a string — empty
/// when absent or when the userinfo carried no colon; D123).
const PASSWORD_PROPERTY: &str = "__rowser_script_url_password";

/// The hidden property carrying the parsed host (a non-empty string).
const HOST_PROPERTY: &str = "__rowser_script_url_host";

/// The hidden property carrying the explicit port (`null` when absent,
/// otherwise a number in `0..=65535`).
const PORT_PROPERTY: &str = "__rowser_script_url_port";

/// The hidden property carrying the absolute path (a non-empty string —
/// the parse normalizes an empty path to `/`).
const PATH_PROPERTY: &str = "__rowser_script_url_path";

/// The hidden property carrying the raw query (`null` when `?` was
/// absent, otherwise a string — an empty query is legal).
const QUERY_PROPERTY: &str = "__rowser_script_url_query";

/// The hidden property carrying the raw fragment (`null` when `#` was
/// absent, otherwise a string — an empty fragment is legal).
const FRAGMENT_PROPERTY: &str = "__rowser_script_url_fragment";

/// The parsed URL components a getter reads (the fail-closed read of the
/// hidden properties).
struct UrlParts {
    scheme: String,
    username: String,
    password: String,
    host: String,
    port: Option<u16>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

/// Installs the `URL` global into a fresh realm. Called from
/// [`JsEngine::new`](crate::JsEngine::new); fail-closed — a construction
/// failure is a [`ScriptError::Engine`].
pub(crate) fn install(context: &mut Context) -> Result<(), ScriptError> {
    let constructor = FunctionObjectBuilder::new(
        context.realm(),
        boa_engine::NativeFunction::from_fn_ptr(url_constructor),
    )
    .name("URL")
    .length(2)
    .constructor(true)
    .build();
    // The `URL.canParse`/`URL.parse` static predicates (D122): own
    // properties of the URL constructor (the browser's placement), not
    // constructors, `this`-agnostic. The builder's default posture is a
    // non-constructor, so `new URL.canParse(…)` throws.
    let can_parse = FunctionObjectBuilder::new(
        context.realm(),
        boa_engine::NativeFunction::from_fn_ptr(can_parse_shim),
    )
    .name("canParse")
    .length(1)
    .build();
    let parse = FunctionObjectBuilder::new(
        context.realm(),
        boa_engine::NativeFunction::from_fn_ptr(parse_shim),
    )
    .name("parse")
    .length(1)
    .build();
    constructor
        .set(JsString::from("canParse"), can_parse, true, context)
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    constructor
        .set(JsString::from("parse"), parse, true, context)
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    context
        .global_object()
        .set(JsString::from("URL"), constructor, true, context)
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    Ok(())
}

/// The `URL` constructor (D93): `new URL(url[, base])` — the url string
/// parses fail-closed through the D65 parser; a string base resolves the
/// url through the D65 relative-reference rules. A call without `new` is
/// the browser's `TypeError` shape (the `headers_constructor` precedent).
/// The instance rides the D56 hidden-state discipline: the parsed
/// components as hidden properties, the getters as accessors, `toString`
/// as an own property (the v0 shape — no prototype layer, recorded).
fn url_constructor(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    if this.is_undefined() {
        return Err(type_error(
            "Failed to construct 'URL': please use the 'new' operator",
        ));
    }
    let url = require_url_string(args.get_or_undefined(0).clone(), "the url")?;
    let parsed: Result<Url, JsError> = match args.get_or_undefined(1).clone() {
        base if base.is_undefined() => {
            Url::parse(&url).map_err(|_| type_error("Failed to construct 'URL': invalid URL"))
        }
        base if base.is_string() => {
            let base = require_url_string(base, "the base")?;
            let base_url = Url::parse(&base)
                .map_err(|_| type_error("Failed to construct 'URL': invalid base URL"))?;
            base_url
                .resolve(&url)
                .map_err(|_| type_error("Failed to construct 'URL': invalid URL"))
        }
        _ => {
            return Err(type_error(
                "Failed to construct 'URL': the base must be a string",
            ));
        }
    };
    let url = parsed?;
    let instance = build_url_instance(&url, context)?;
    Ok(instance.into())
}

/// The `URL.canParse(url[, base])` static (D122): `true` when `url`
/// (resolved against `base` when present) parses through the D65 parser,
/// `false` otherwise. `this` is agnostic (the D121 producer precedent);
/// not a constructor. A non-string argument is a `TypeError` (the D90
/// string-gate shape — the browser coerces via Web IDL, recorded).
fn can_parse_shim(_this: &JsValue, args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    let parsed = parse_url_static_args(args, "canParse")?;
    Ok(JsValue::from(parsed.is_some()))
}

/// The `URL.parse(url[, base])` static (D122): a URL instance when `url`
/// (resolved against `base` when present) parses, `null` otherwise. The
/// argument gates and `this` posture match [`can_parse_shim`].
fn parse_shim(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    match parse_url_static_args(args, "parse")? {
        Some(parsed) => Ok(build_url_instance(&parsed, context)?.into()),
        None => Ok(JsValue::null()),
    }
}

/// Gates the url/base arguments and parses for the static predicates
/// (D122). A type error (a non-string url, a missing url, or a present
/// non-string base) propagates as a `TypeError` (the D90 string-gate
/// shape — the browser coerces via Web IDL, recorded); a value error (an
/// unparseable url or base string) returns `Ok(None)` so the caller
/// yields `false`/`null` — a bad base is a value error here, unlike the
/// constructor's throw. `method` names the static in the messages.
fn parse_url_static_args(args: &[JsValue], method: &str) -> JsResult<Option<Url>> {
    let url_value = args.get_or_undefined(0).clone();
    if !url_value.is_string() {
        return Err(type_error(format!(
            "Failed to execute '{method}' on 'URL': the url must be a string"
        )));
    }
    let url = url_value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default();
    match args.get_or_undefined(1).clone() {
        base if base.is_undefined() => Ok(Url::parse(&url).ok()),
        base if base.is_string() => {
            let base = base
                .as_string()
                .map(|text| text.to_std_string_lossy())
                .unwrap_or_default();
            match Url::parse(&base) {
                Ok(base_url) => Ok(base_url.resolve(&url).ok()),
                Err(_) => Ok(None),
            }
        }
        _ => Err(type_error(format!(
            "Failed to execute '{method}' on 'URL': the base must be a string"
        ))),
    }
}

/// Builds one URL instance over `url` (D93): the parsed components as
/// hidden properties (the D56 discipline), the component getters as
/// accessors (the `classList.length` precedent — no setter in v0), and
/// `toString` as an own property.
fn build_url_instance(url: &Url, context: &mut Context) -> JsResult<JsObject> {
    let href_get = getter(context, "href", href_shim);
    let protocol_get = getter(context, "protocol", protocol_shim);
    let username_get = getter(context, "username", username_shim);
    let password_get = getter(context, "password", password_shim);
    let host_get = getter(context, "host", host_shim);
    let hostname_get = getter(context, "hostname", hostname_shim);
    let port_get = getter(context, "port", port_shim);
    let pathname_get = getter(context, "pathname", pathname_shim);
    let search_get = getter(context, "search", search_shim);
    let hash_get = getter(context, "hash", hash_shim);
    let origin_get = getter(context, "origin", origin_shim);
    let search_params_get = getter(context, "searchParams", search_params_shim);
    // The D124 setter surface: the settable components ride as accessor
    // setters (the same native-function builder as the getters); origin
    // and searchParams stay getter-only (the browser shape).
    let href_set = getter(context, "href", set_href_shim);
    let protocol_set = getter(context, "protocol", set_protocol_shim);
    let username_set = getter(context, "username", set_username_shim);
    let password_set = getter(context, "password", set_password_shim);
    let host_set = getter(context, "host", set_host_shim);
    let hostname_set = getter(context, "hostname", set_hostname_shim);
    let port_set = getter(context, "port", set_port_shim);
    let pathname_set = getter(context, "pathname", set_pathname_shim);
    let search_set = getter(context, "search", set_search_shim);
    let hash_set = getter(context, "hash", set_hash_shim);
    let to_string = FunctionObjectBuilder::new(
        context.realm(),
        boa_engine::NativeFunction::from_fn_ptr(to_string_shim),
    )
    .name("toString")
    .length(0)
    .build();
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(
            JsString::from(SCHEME_PROPERTY),
            JsString::from(url.scheme.clone()),
            Attribute::all(),
        )
        .property(
            JsString::from(USERNAME_PROPERTY),
            JsString::from(url.username.clone()),
            Attribute::all(),
        )
        .property(
            JsString::from(PASSWORD_PROPERTY),
            JsString::from(url.password.clone()),
            Attribute::all(),
        )
        .property(
            JsString::from(HOST_PROPERTY),
            JsString::from(url.host.clone()),
            Attribute::all(),
        )
        .property(
            JsString::from(PORT_PROPERTY),
            match url.port {
                None => JsValue::null(),
                Some(port) => JsValue::from(port),
            },
            Attribute::all(),
        )
        .property(
            JsString::from(PATH_PROPERTY),
            JsString::from(url.path.clone()),
            Attribute::all(),
        )
        .property(
            JsString::from(QUERY_PROPERTY),
            match &url.query {
                None => JsValue::null(),
                Some(query) => JsString::from(query.clone()).into(),
            },
            Attribute::all(),
        )
        .property(
            JsString::from(FRAGMENT_PROPERTY),
            match &url.fragment {
                None => JsValue::null(),
                Some(fragment) => JsString::from(fragment.clone()).into(),
            },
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
            Some(protocol_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("username"),
            Some(username_get),
            Some(username_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("password"),
            Some(password_get),
            Some(password_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("host"),
            Some(host_get),
            Some(host_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("hostname"),
            Some(hostname_get),
            Some(hostname_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("port"),
            Some(port_get),
            Some(port_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("pathname"),
            Some(pathname_get),
            Some(pathname_set),
            Attribute::all(),
        )
        .accessor(
            JsString::from("search"),
            Some(search_get),
            Some(search_set),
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
        .accessor(
            JsString::from("searchParams"),
            Some(search_params_get),
            None,
            Attribute::all(),
        )
        .property(JsString::from("toString"), to_string, Attribute::all());
    Ok(initializer.build())
}

/// The `url.searchParams` getter (D101): the URL's query component as a
/// bound [`URLSearchParams`](crate::search_params) — the query string
/// parses through the urlencoded parser and the instance carries the
/// owning URL for the live write-back (the browser's shape — a mutation
/// updates `url.search`/`url.href`). The receiver gate rides the query
/// read (a foreign/tampered receiver fails closed, the D56 class).
fn search_params_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let instance = this
        .as_object()
        .ok_or_else(|| type_error("URL.searchParams read without a URL instance"))?;
    let query = read_component_optional_string(&instance, QUERY_PROPERTY, "search", context)?;
    let search_params =
        crate::search_params::build_bound_instance(query.as_deref(), instance.clone(), context)?;
    Ok(search_params.into())
}

/// Writes the re-serialized query back onto an owning URL object's
/// hidden query property (the D101 live write-back — `None` clears the
/// query so the serialization drops the `?`, `Some` sets it). Crate-
/// visible: the [`URLSearchParams`](crate::search_params) mutation
/// methods ride it through the owner back reference.
pub(crate) fn write_back_query(
    owner: &JsObject,
    query: Option<&str>,
    context: &mut Context,
) -> JsResult<()> {
    let value = match query {
        None => JsValue::null(),
        Some(query) => JsValue::from(JsString::from(query)),
    };
    owner
        .set(JsString::from(QUERY_PROPERTY), value, true, context)
        .map(|_| ())
        .map_err(|error| {
            type_error(format!(
                "URL.searchParams: the owning URL is malformed ({error})"
            ))
        })
}

/// One getter function (the `classList` length-getter shape — a safe
/// native function over the instance's hidden state).
fn getter(
    context: &mut Context,
    name: &str,
    shim: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> JsFunction {
    FunctionObjectBuilder::new(
        context.realm(),
        boa_engine::NativeFunction::from_fn_ptr(shim),
    )
    .name(name)
    .length(0)
    .build()
}

/// The url/base argument gate: a non-string is a `TypeError` (the D90
/// string-gate shape — no Web IDL ToString conversion, recorded). `who`
/// names the argument in the message.
fn require_url_string(value: JsValue, who: &str) -> JsResult<String> {
    if !value.is_string() {
        return Err(type_error(format!(
            "Failed to construct 'URL': {who} must be a string"
        )));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// Reads one hidden string component (fail-closed — a foreign receiver
/// reads `undefined`, a tampered value a non-string; both are a
/// `TypeError`, the D56 class). `who` names the component in the message.
fn require_component_string(
    instance: &JsObject,
    property: &str,
    who: &str,
    context: &mut Context,
) -> JsResult<String> {
    let value = instance.get(JsString::from(property), context)?;
    if !value.is_string() {
        return Err(type_error(format!(
            "URL.{who}: the {who} component is malformed"
        )));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// Reads one hidden nullable-string component (`null` when absent, a
/// string when present; anything else fails closed — the D56 class).
fn read_component_optional_string(
    instance: &JsObject,
    property: &str,
    who: &str,
    context: &mut Context,
) -> JsResult<Option<String>> {
    let value = instance.get(JsString::from(property), context)?;
    if value.is_null() {
        return Ok(None);
    }
    if !value.is_string() {
        return Err(type_error(format!(
            "URL.{who}: the {who} component is malformed"
        )));
    }
    Ok(Some(
        value
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default(),
    ))
}

/// Reads every hidden component into a [`UrlParts`] (fail-closed — the
/// D56 tamper class: a foreign receiver or a tampered field is a
/// `TypeError`, never a panicking read).
fn read_url_parts(this: &JsValue, context: &mut Context) -> JsResult<UrlParts> {
    let instance = this
        .as_object()
        .ok_or_else(|| type_error("URL read without a URL instance"))?;
    let scheme = require_component_string(&instance, SCHEME_PROPERTY, "scheme", context)?;
    if scheme.is_empty() {
        return Err(type_error("URL: the scheme component is malformed"));
    }
    // The userinfo components are always-present strings (empty when
    // absent — the D123 shape); a tampered non-string (including null)
    // fails closed like every other component.
    let username = require_component_string(&instance, USERNAME_PROPERTY, "username", context)?;
    let password = require_component_string(&instance, PASSWORD_PROPERTY, "password", context)?;
    let host = require_component_string(&instance, HOST_PROPERTY, "host", context)?;
    if host.is_empty() {
        return Err(type_error("URL: the host component is malformed"));
    }
    let path = require_component_string(&instance, PATH_PROPERTY, "pathname", context)?;
    if path.is_empty() {
        return Err(type_error("URL: the pathname component is malformed"));
    }
    let port = read_component_port(&instance, context)?;
    let query = read_component_optional_string(&instance, QUERY_PROPERTY, "search", context)?;
    let fragment = read_component_optional_string(&instance, FRAGMENT_PROPERTY, "hash", context)?;
    Ok(UrlParts {
        scheme,
        username,
        password,
        host,
        port,
        path,
        query,
        fragment,
    })
}

/// Reads the hidden port component (`null` → `None`; otherwise a finite
/// integer in `0..=65535` — a tampered value fails closed, the D56
/// class).
fn read_component_port(instance: &JsObject, context: &mut Context) -> JsResult<Option<u16>> {
    let value = instance.get(JsString::from(PORT_PROPERTY), context)?;
    if value.is_null() {
        return Ok(None);
    }
    let number = value.to_number(context)?;
    if !number.is_finite() || number < 0.0 || number > 65535.0 || number.fract() != 0.0 {
        return Err(type_error("URL: the port component is malformed"));
    }
    Ok(Some(number as u16))
}

/// The port suffix of `host` (the browser's `host` getter shape): the
/// explicit port rides only when it is not the scheme's default. Shared
/// with the `location` surface (the D95 companion — one port-suffix rule).
pub(crate) fn port_suffix(scheme: &str, port: Option<u16>) -> String {
    match port {
        None => String::new(),
        Some(port) if Some(port) == Url::default_port_for_scheme(scheme) => String::new(),
        Some(port) => format!(":{port}"),
    }
}

/// The `url.href` getter: the full serialization (the D65 `Display`
/// shape — the single source; the default port drops, `?`/`#` ride only
/// when present).
fn href_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parts = read_url_parts(this, context)?;
    let url = Url {
        scheme: parts.scheme,
        username: parts.username,
        password: parts.password,
        host: parts.host,
        port: parts.port,
        path: parts.path,
        query: parts.query,
        fragment: parts.fragment,
    };
    Ok(JsValue::from(JsString::from(url.to_string())))
}

/// The `url.protocol` getter: the scheme with its colon (`"https:"`).
fn protocol_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parts = read_url_parts(this, context)?;
    Ok(JsValue::from(JsString::from(format!("{}:", parts.scheme))))
}

/// The `url.username` getter: the userinfo username component (the
/// D123 userinfo shape — the parser percent-encodes it at parse time;
/// empty when the URL carries no userinfo).
fn username_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parts = read_url_parts(this, context)?;
    Ok(JsValue::from(JsString::from(parts.username)))
}

/// The `url.password` getter: the userinfo password component (the D123
/// shape — empty when absent or when the userinfo carried no colon).
fn password_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parts = read_url_parts(this, context)?;
    Ok(JsValue::from(JsString::from(parts.password)))
}

/// The `url.host` getter: the host with the non-default port suffix (the
/// browser's shape).
fn host_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parts = read_url_parts(this, context)?;
    Ok(JsValue::from(JsString::from(format!(
        "{}{}",
        parts.host,
        port_suffix(&parts.scheme, parts.port)
    ))))
}

/// The `url.hostname` getter: the host without the port.
fn hostname_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parts = read_url_parts(this, context)?;
    Ok(JsValue::from(JsString::from(parts.host)))
}

/// The `url.port` getter: the explicit port, `""` when absent or the
/// scheme's default (the browser's shape).
fn port_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parts = read_url_parts(this, context)?;
    let port = match parts.port {
        None => String::new(),
        Some(port) if Some(port) == Url::default_port_for_scheme(&parts.scheme) => String::new(),
        Some(port) => port.to_string(),
    };
    Ok(JsValue::from(JsString::from(port)))
}

/// The `url.pathname` getter: the absolute path.
fn pathname_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parts = read_url_parts(this, context)?;
    Ok(JsValue::from(JsString::from(parts.path)))
}

/// The `url.search` getter: `"?{query}"` when a non-empty query is
/// present, `""` otherwise (the browser's shape — an empty query `?`
/// reads `""`).
fn search_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parts = read_url_parts(this, context)?;
    let search = match &parts.query {
        Some(query) if !query.is_empty() => format!("?{query}"),
        _ => String::new(),
    };
    Ok(JsValue::from(JsString::from(search)))
}

/// The `url.hash` getter: `"{fragment}"`-with-`#` when a non-empty
/// fragment is present, `""` otherwise (the browser's shape — an empty
/// fragment `#` reads `""`).
fn hash_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parts = read_url_parts(this, context)?;
    let hash = match &parts.fragment {
        Some(fragment) if !fragment.is_empty() => format!("#{fragment}"),
        _ => String::new(),
    };
    Ok(JsValue::from(JsString::from(hash)))
}

/// The `url.origin` getter: the serialized origin (`"scheme://host"`
/// with a non-default port) or the string `"null"` for an opaque scheme
/// (the browser's shape).
fn origin_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let parts = read_url_parts(this, context)?;
    let url = Url {
        scheme: parts.scheme,
        username: parts.username,
        password: parts.password,
        host: parts.host,
        port: parts.port,
        path: parts.path,
        query: parts.query,
        fragment: parts.fragment,
    };
    let origin = url.origin().unwrap_or_else(|| "null".to_string());
    Ok(JsValue::from(JsString::from(origin)))
}

/// The `url.toString()` method: the href serialization (the single
/// source — the D65 `Display`).
fn to_string_shim(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    href_shim(this, _args, context)
}

// ---- D124: the setter surface ----
//
// The setters ride the D65 parser's normalization as the single source
// (the `rowser_net` primitives exposed for this surface): the href
// setter re-parses, the protocol/hostname/host setters ride the scheme
// and host rules, the username/password setters ride the D123 userinfo
// encoder, and the pathname setter rides the dot-segment algorithm. The
// non-string value gate is the D90 string-gate posture (the browser's
// Web IDL coercion is recorded as a divergence); every setter reads the
// hidden components before writing, so a tampered receiver fails closed
// (the D56 class — the href setter replaces every component and so
// reads nothing).

/// The D124 setter value gate: a non-string is a `TypeError` (the D90
/// string-gate posture — no Web IDL ToString conversion, recorded).
/// `prop` names the property in the message.
fn require_setter_string(args: &[JsValue], prop: &str) -> JsResult<String> {
    let value = args.get_or_undefined(0).clone();
    if !value.is_string() {
        return Err(type_error(format!(
            "Failed to set '{prop}' on 'URL': the value must be a string"
        )));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// Writes the eight hidden components back onto the instance (the D124
/// setter write-back — one shape across every setter).
fn write_url_parts(instance: &JsObject, parts: &UrlParts, context: &mut Context) -> JsResult<()> {
    fn set_prop(
        instance: &JsObject,
        context: &mut Context,
        property: &str,
        value: JsValue,
    ) -> JsResult<()> {
        instance
            .set(JsString::from(property), value, true, context)
            .map(|_| ())
            .map_err(|error| type_error(format!("URL: the setter write-back failed ({error})")))
    }
    set_prop(
        instance,
        context,
        SCHEME_PROPERTY,
        JsValue::from(JsString::from(parts.scheme.clone())),
    )?;
    set_prop(
        instance,
        context,
        USERNAME_PROPERTY,
        JsValue::from(JsString::from(parts.username.clone())),
    )?;
    set_prop(
        instance,
        context,
        PASSWORD_PROPERTY,
        JsValue::from(JsString::from(parts.password.clone())),
    )?;
    set_prop(
        instance,
        context,
        HOST_PROPERTY,
        JsValue::from(JsString::from(parts.host.clone())),
    )?;
    set_prop(
        instance,
        context,
        PORT_PROPERTY,
        match parts.port {
            None => JsValue::null(),
            Some(port) => JsValue::from(port),
        },
    )?;
    set_prop(
        instance,
        context,
        PATH_PROPERTY,
        JsValue::from(JsString::from(parts.path.clone())),
    )?;
    set_prop(
        instance,
        context,
        QUERY_PROPERTY,
        match &parts.query {
            None => JsValue::null(),
            Some(query) => JsValue::from(JsString::from(query.clone())),
        },
    )?;
    set_prop(
        instance,
        context,
        FRAGMENT_PROPERTY,
        match &parts.fragment {
            None => JsValue::null(),
            Some(fragment) => JsValue::from(JsString::from(fragment.clone())),
        },
    )?;
    Ok(())
}

/// The receiver gate for the setter write-back: the instance object (a
/// non-object receiver fails closed — the D56 class).
fn require_url_instance(this: &JsValue) -> JsResult<JsObject> {
    this.as_object()
        .ok_or_else(|| type_error("URL set without a URL instance"))
}

/// The `url.href` setter (D124): re-parse the value as an absolute url
/// (the setter carries no base — the probe-measured browser shape) and
/// replace every component. A relative, malformed, or empty value is a
/// value error (the browser's `TypeError`).
fn set_href_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = require_setter_string(args, "href")?;
    let parsed = Url::parse(&value)
        .map_err(|_| type_error("Failed to set 'href' on 'URL': the url is invalid"))?;
    let instance = require_url_instance(this)?;
    let parts = UrlParts {
        scheme: parsed.scheme,
        username: parsed.username,
        password: parsed.password,
        host: parsed.host,
        port: parsed.port,
        path: parsed.path,
        query: parsed.query,
        fragment: parsed.fragment,
    };
    write_url_parts(&instance, &parts, context)?;
    Ok(JsValue::undefined())
}

/// The `url.protocol` setter (D124): set the scheme (the trailing colon
/// is optional, the value lowercases through the parser's rule). A value
/// that is not a valid scheme is a silent no-op (the probe-measured
/// browser shape — the url is unchanged, no throw).
fn set_protocol_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = require_setter_string(args, "protocol")?;
    let mut parts = read_url_parts(this, context)?;
    let scheme = value
        .strip_suffix(':')
        .unwrap_or(value.as_str())
        .to_ascii_lowercase();
    if rowser_net::is_valid_scheme(&scheme) {
        parts.scheme = scheme;
    }
    let instance = require_url_instance(this)?;
    write_url_parts(&instance, &parts, context)?;
    Ok(JsValue::undefined())
}

/// The `url.username` setter (D124): the value rides the D123 userinfo
/// percent-encode set; the password component is preserved.
fn set_username_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = require_setter_string(args, "username")?;
    let mut parts = read_url_parts(this, context)?;
    parts.username = rowser_net::percent_encode_userinfo_part(&value);
    let instance = require_url_instance(this)?;
    write_url_parts(&instance, &parts, context)?;
    Ok(JsValue::undefined())
}

/// The `url.password` setter (D124): the value rides the D123 userinfo
/// percent-encode set; the username component is preserved.
fn set_password_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = require_setter_string(args, "password")?;
    let mut parts = read_url_parts(this, context)?;
    parts.password = rowser_net::percent_encode_userinfo_part(&value);
    let instance = require_url_instance(this)?;
    write_url_parts(&instance, &parts, context)?;
    Ok(JsValue::undefined())
}

/// The `url.host` setter (D124): split the value as `host[:port]`
/// through the parser's authority rule; a value port overrides, and a
/// value without a port keeps the current port (the probe-measured
/// browser shape).
fn set_host_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = require_setter_string(args, "host")?;
    let mut parts = read_url_parts(this, context)?;
    let (host, port) = rowser_net::split_authority(&value)
        .map_err(|_| type_error("Failed to set 'host' on 'URL': the host is invalid"))?;
    parts.host = host;
    if let Some(port) = port {
        parts.port = Some(port);
    }
    let instance = require_url_instance(this)?;
    write_url_parts(&instance, &parts, context)?;
    Ok(JsValue::undefined())
}

/// The `url.hostname` setter (D124): the host normalizes through the
/// parser's host rule (lowercase outside percent-escapes); the port is
/// preserved.
fn set_hostname_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = require_setter_string(args, "hostname")?;
    let mut parts = read_url_parts(this, context)?;
    parts.host = rowser_net::normalize_host(&value)
        .map_err(|_| type_error("Failed to set 'hostname' on 'URL': the hostname is invalid"))?;
    let instance = require_url_instance(this)?;
    write_url_parts(&instance, &parts, context)?;
    Ok(JsValue::undefined())
}

/// The `url.port` setter (D124): the empty value clears the port, a
/// decimal in `u16` range sets it, and a non-numeric or out-of-range
/// value is a silent no-op (the probe-measured browser shape).
fn set_port_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = require_setter_string(args, "port")?;
    let mut parts = read_url_parts(this, context)?;
    if value.is_empty() {
        parts.port = None;
    } else if value.bytes().all(|b| b.is_ascii_digit())
        && let Ok(port) = value.parse::<u16>()
    {
        parts.port = Some(port);
    }
    let instance = require_url_instance(this)?;
    write_url_parts(&instance, &parts, context)?;
    Ok(JsValue::undefined())
}

/// The `url.pathname` setter (D124): a relative value gains a leading
/// slash, dot segments resolve through the parser's algorithm, and the
/// empty value normalizes to `/`; the query and fragment are preserved.
fn set_pathname_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = require_setter_string(args, "pathname")?;
    let mut parts = read_url_parts(this, context)?;
    parts.path = if value.is_empty() {
        "/".to_string()
    } else {
        let with_slash = if value.starts_with('/') {
            value.clone()
        } else {
            format!("/{value}")
        };
        rowser_net::remove_dot_segments(&with_slash)
    };
    let instance = require_url_instance(this)?;
    write_url_parts(&instance, &parts, context)?;
    Ok(JsValue::undefined())
}

/// The `url.search` setter (D124): the leading `?` is optional, the
/// empty value clears the query, and the fragment is preserved.
fn set_search_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = require_setter_string(args, "search")?;
    let mut parts = read_url_parts(this, context)?;
    let query = value.strip_prefix('?').unwrap_or(value.as_str());
    parts.query = if query.is_empty() {
        None
    } else {
        Some(query.to_string())
    };
    let instance = require_url_instance(this)?;
    write_url_parts(&instance, &parts, context)?;
    Ok(JsValue::undefined())
}

/// The `url.hash` setter (D124): the leading `#` is optional, the empty
/// value clears the fragment, and the query is preserved.
fn set_hash_shim(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = require_setter_string(args, "hash")?;
    let mut parts = read_url_parts(this, context)?;
    let fragment = value.strip_prefix('#').unwrap_or(value.as_str());
    parts.fragment = if fragment.is_empty() {
        None
    } else {
        Some(fragment.to_string())
    };
    let instance = require_url_instance(this)?;
    write_url_parts(&instance, &parts, context)?;
    Ok(JsValue::undefined())
}

#[cfg(test)]
mod tests {
    use crate::engine::{JsEngine, ScriptError, ScriptValue};

    #[test]
    fn should_expose_the_parsed_components_of_an_absolute_url() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var u = new URL('https://example.com:8443/a/b?q=1#top'); \
                 window.__href = u.href; \
                 window.__protocol = u.protocol; \
                 window.__host = u.host; \
                 window.__hostname = u.hostname; \
                 window.__port = u.port; \
                 window.__pathname = u.pathname; \
                 window.__search = u.search; \
                 window.__hash = u.hash; \
                 window.__username = u.username; \
                 window.__password = u.password;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__href").expect("valid source"),
            ScriptValue::String("https://example.com:8443/a/b?q=1#top".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__protocol").expect("valid source"),
            ScriptValue::String("https:".to_owned()),
            "protocol carries the scheme with its colon"
        );
        assert_eq!(
            engine.evaluate("window.__host").expect("valid source"),
            ScriptValue::String("example.com:8443".to_owned()),
            "host carries the non-default port"
        );
        assert_eq!(
            engine.evaluate("window.__hostname").expect("valid source"),
            ScriptValue::String("example.com".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__port").expect("valid source"),
            ScriptValue::String("8443".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__pathname").expect("valid source"),
            ScriptValue::String("/a/b".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__search").expect("valid source"),
            ScriptValue::String("?q=1".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__hash").expect("valid source"),
            ScriptValue::String("#top".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__username").expect("valid source"),
            ScriptValue::String(String::new()),
            "the v0 parser does not model userinfo — empty (recorded)"
        );
        assert_eq!(
            engine.evaluate("window.__password").expect("valid source"),
            ScriptValue::String(String::new())
        );
    }

    #[test]
    fn should_omit_the_default_port_from_the_port_and_host_getters() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var a = new URL('http://a.com:80/x'); \
                 var b = new URL('http://a.com:8080/x'); \
                 window.__a_port = a.port; \
                 window.__a_host = a.host; \
                 window.__b_port = b.port; \
                 window.__b_host = b.host;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__a_port").expect("valid source"),
            ScriptValue::String(String::new()),
            "the default port reads the empty string (the browser's shape)"
        );
        assert_eq!(
            engine.evaluate("window.__a_host").expect("valid source"),
            ScriptValue::String("a.com".to_owned()),
            "the default port drops from host too"
        );
        assert_eq!(
            engine.evaluate("window.__b_port").expect("valid source"),
            ScriptValue::String("8080".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__b_host").expect("valid source"),
            ScriptValue::String("a.com:8080".to_owned())
        );
    }

    #[test]
    fn should_serialize_the_search_and_hash_as_empty_strings_when_absent_or_empty() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var a = new URL('http://a.com/p'); \
                 var b = new URL('http://a.com/p?'); \
                 var c = new URL('http://a.com/p#'); \
                 var d = new URL('http://a.com/p?q=1#f'); \
                 window.__a = a.search + '|' + a.hash; \
                 window.__b = b.search; \
                 window.__c = c.hash; \
                 window.__d = d.search + '|' + d.hash;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__a").expect("valid source"),
            ScriptValue::String("|".to_owned()),
            "an absent query/fragment reads the empty string"
        );
        assert_eq!(
            engine.evaluate("window.__b").expect("valid source"),
            ScriptValue::String(String::new()),
            "an empty query (`?`) reads the empty string (the browser's shape)"
        );
        assert_eq!(
            engine.evaluate("window.__c").expect("valid source"),
            ScriptValue::String(String::new()),
            "an empty fragment (`#`) reads the empty string"
        );
        assert_eq!(
            engine.evaluate("window.__d").expect("valid source"),
            ScriptValue::String("?q=1|#f".to_owned())
        );
    }

    #[test]
    fn should_resolve_a_relative_url_against_the_base() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var u = new URL('b', 'http://a.com/dir/page'); \
                 window.__href = u.href; \
                 var v = new URL('//b.com/y', 'https://a.com/x/'); \
                 window.__v = v.href;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__href").expect("valid source"),
            ScriptValue::String("http://a.com/dir/b".to_owned()),
            "the base resolves through the D65 relative-reference rules"
        );
        assert_eq!(
            engine.evaluate("window.__v").expect("valid source"),
            ScriptValue::String("https://b.com/y".to_owned()),
            "the scheme-relative form rides the base's scheme"
        );
    }

    #[test]
    fn should_report_the_origin_string_or_the_null_string_for_opaque_schemes() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.__http = new URL('http://a.com/x').origin; \
                 window.__port = new URL('https://a.com:8443/x').origin; \
                 window.__ftp = new URL('ftp://a.com/x').origin;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__http").expect("valid source"),
            ScriptValue::String("http://a.com".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__port").expect("valid source"),
            ScriptValue::String("https://a.com:8443".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__ftp").expect("valid source"),
            ScriptValue::String("null".to_owned()),
            "an opaque scheme reads the string 'null' (the browser's shape)"
        );
    }

    #[test]
    fn should_serialize_round_trip_through_to_string() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var u = new URL('http://a.com/p?q=1#f'); \
                 window.__match = u.toString() === u.href;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__match").expect("valid source"),
            ScriptValue::Boolean(true),
            "toString rides the href serialization (the single source)"
        );
    }

    #[test]
    fn should_fail_closed_on_a_malformed_url() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "new URL('not a url');",
            "new URL('http://');",
            "new URL(':x');",
            "new URL('http://exa mple.com/');",
            "new URL('http://a.com:80x/');",
            "new URL('b', 'not a base');",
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
    fn should_fail_closed_on_a_call_without_new() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("URL('http://a.com/');")
            .expect_err("a call without new fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_on_a_non_string_url_or_base() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "new URL(42);",
            "new URL('http://a.com/', 42);",
            "new URL();",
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
    fn should_fail_closed_on_a_tampered_component() {
        // The D56 tamper class: the hidden components are host-written;
        // a tampered value fails closed rather than failing the read.
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "var u = new URL('http://a.com/'); \
             u.__rowser_script_url_host = 42; \
             u.host;",
            "var u = new URL('http://a.com/'); \
             u.__rowser_script_url_port = 'abc'; \
             u.port;",
            "var u = new URL('http://a.com/'); \
             u.__rowser_script_url_query = true; \
             u.search;",
            "var u = new URL('http://a.com/'); \
             u.__rowser_script_url_scheme = ''; \
             u.protocol;",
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
    fn should_expose_the_url_statics_as_own_constructor_properties() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.__canParseType = typeof URL.canParse; \
                 window.__parseType = typeof URL.parse; \
                 window.__canParseLength = URL.canParse.length; \
                 window.__parseLength = URL.parse.length; \
                 window.__canParseOwn = Object.prototype.hasOwnProperty.call(URL, 'canParse'); \
                 window.__parseOwn = Object.prototype.hasOwnProperty.call(URL, 'parse'); \
                 window.__canParseName = URL.canParse.name; \
                 window.__parseName = URL.parse.name;",
            )
            .expect("valid source");
        assert_eq!(
            engine
                .evaluate("window.__canParseType")
                .expect("valid source"),
            ScriptValue::String("function".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__parseType").expect("valid source"),
            ScriptValue::String("function".to_owned())
        );
        assert_eq!(
            engine
                .evaluate("window.__canParseLength")
                .expect("valid source"),
            ScriptValue::Number(1.0)
        );
        assert_eq!(
            engine
                .evaluate("window.__parseLength")
                .expect("valid source"),
            ScriptValue::Number(1.0)
        );
        assert_eq!(
            engine
                .evaluate("window.__canParseOwn")
                .expect("valid source"),
            ScriptValue::Boolean(true),
            "the statics are own properties of the URL constructor (the browser's placement)"
        );
        assert_eq!(
            engine.evaluate("window.__parseOwn").expect("valid source"),
            ScriptValue::Boolean(true)
        );
        assert_eq!(
            engine
                .evaluate("window.__canParseName")
                .expect("valid source"),
            ScriptValue::String("canParse".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__parseName").expect("valid source"),
            ScriptValue::String("parse".to_owned())
        );
    }

    #[test]
    fn should_report_can_parse_as_a_boolean_for_valid_and_invalid_urls() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.__abs = URL.canParse('https://example.com'); \
                 window.__bare = URL.canParse('not a url'); \
                 window.__empty = URL.canParse(''); \
                 window.__rel = URL.canParse('/path'); \
                 window.__malformed = URL.canParse('http://');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__abs").expect("valid source"),
            ScriptValue::Boolean(true)
        );
        assert_eq!(
            engine.evaluate("window.__bare").expect("valid source"),
            ScriptValue::Boolean(false)
        );
        assert_eq!(
            engine.evaluate("window.__empty").expect("valid source"),
            ScriptValue::Boolean(false),
            "an empty string is a value error -> false, not a throw (the predicate shape)"
        );
        assert_eq!(
            engine.evaluate("window.__rel").expect("valid source"),
            ScriptValue::Boolean(false),
            "a relative reference without a base does not parse"
        );
        assert_eq!(
            engine.evaluate("window.__malformed").expect("valid source"),
            ScriptValue::Boolean(false)
        );
    }

    #[test]
    fn should_return_a_url_instance_or_null_from_parse() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var u = URL.parse('https://example.com:8443/a?q=1#t'); \
                 window.__href = u.href; \
                 window.__null_bare = URL.parse('not a url'); \
                 window.__null_empty = URL.parse(''); \
                 window.__null_rel = URL.parse('/path');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__href").expect("valid source"),
            ScriptValue::String("https://example.com:8443/a?q=1#t".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__null_bare").expect("valid source"),
            ScriptValue::Null
        );
        assert_eq!(
            engine
                .evaluate("window.__null_empty")
                .expect("valid source"),
            ScriptValue::Null
        );
        assert_eq!(
            engine.evaluate("window.__null_rel").expect("valid source"),
            ScriptValue::Null
        );
    }

    #[test]
    fn should_resolve_the_url_against_the_base_in_the_statics() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.__can_rel = URL.canParse('/path', 'https://example.com'); \
                 var u = URL.parse('/path', 'https://example.com'); \
                 window.__rel_href = u.href; \
                 var v = URL.parse('rel', 'https://example.com/base/page'); \
                 window.__relpath_href = v.href; \
                 window.__can_abs = URL.canParse('https://other.com', 'https://example.com'); \
                 var w = URL.parse('https://other.com', 'https://example.com'); \
                 window.__abs_href = w.href; \
                 window.__can_badbase = URL.canParse('/path', 'not a url'); \
                 window.__null_badbase = URL.parse('/path', 'not a url');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__can_rel").expect("valid source"),
            ScriptValue::Boolean(true)
        );
        assert_eq!(
            engine.evaluate("window.__rel_href").expect("valid source"),
            ScriptValue::String("https://example.com/path".to_owned())
        );
        assert_eq!(
            engine
                .evaluate("window.__relpath_href")
                .expect("valid source"),
            ScriptValue::String("https://example.com/base/rel".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__can_abs").expect("valid source"),
            ScriptValue::Boolean(true)
        );
        assert_eq!(
            engine.evaluate("window.__abs_href").expect("valid source"),
            ScriptValue::String("https://other.com/".to_owned()),
            "an absolute url ignores the base"
        );
        assert_eq!(
            engine
                .evaluate("window.__can_badbase")
                .expect("valid source"),
            ScriptValue::Boolean(false),
            "an unparseable base is a value error -> false (the predicate shape)"
        );
        assert_eq!(
            engine
                .evaluate("window.__null_badbase")
                .expect("valid source"),
            ScriptValue::Null
        );
    }

    #[test]
    fn should_fail_closed_on_a_non_string_argument_in_the_statics() {
        // The D90 string-gate shape rides the statics: a non-string url, a
        // missing url, or a present non-string base is a TypeError (the
        // browser coerces via Web IDL — recorded divergence).
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "URL.canParse(42);",
            "URL.canParse(null);",
            "URL.canParse();",
            "URL.parse(42);",
            "URL.parse(null);",
            "URL.parse();",
            "URL.canParse('http://a.com/', 42);",
            "URL.parse('http://a.com/', 42);",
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
    fn should_be_this_agnostic_and_not_constructors() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.__can_null = URL.canParse.call(null, 'https://example.com'); \
                 window.__can_undef = URL.canParse.call(undefined, 'https://example.com'); \
                 var u = URL.parse.call(null, 'https://example.com'); \
                 window.__parse_href = u.href;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__can_null").expect("valid source"),
            ScriptValue::Boolean(true),
            "this is agnostic (the D121 producer precedent)"
        );
        assert_eq!(
            engine.evaluate("window.__can_undef").expect("valid source"),
            ScriptValue::Boolean(true)
        );
        assert_eq!(
            engine
                .evaluate("window.__parse_href")
                .expect("valid source"),
            ScriptValue::String("https://example.com/".to_owned())
        );
        for source in [
            "new URL.canParse('https://example.com');",
            "new URL.parse('https://example.com');",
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
    fn should_expose_the_username_and_password_from_userinfo() {
        // The A/S probe shapes: the userinfo components ride the getters,
        // the href/toString round trip carries them, and the statics ride
        // the parser.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var u = new URL('https://user:pass@example.com/a'); \
                 window.__username = u.username; \
                 window.__password = u.password; \
                 window.__href = u.href; \
                 window.__toString = u.toString(); \
                 window.__canParse = URL.canParse('https://user:pass@example.com');",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__username").expect("valid source"),
            ScriptValue::String("user".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__password").expect("valid source"),
            ScriptValue::String("pass".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__href").expect("valid source"),
            ScriptValue::String("https://user:pass@example.com/a".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__toString").expect("valid source"),
            ScriptValue::String("https://user:pass@example.com/a".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__canParse").expect("valid source"),
            ScriptValue::Boolean(true),
            "the statics ride the parser (the S probe shape)"
        );
    }

    #[test]
    fn should_encode_the_userinfo_set_members_in_the_getters() {
        // The E/H probe shapes ride the parser's encoder.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var u = new URL('https://us er@example.com'); \
                 window.__space = u.username; \
                 var v = new URL('https://a@b@example.com'); \
                 window.__at = v.username; \
                 window.__atHost = v.hostname;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__space").expect("valid source"),
            ScriptValue::String("us%20er".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__at").expect("valid source"),
            ScriptValue::String("a%40b".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__atHost").expect("valid source"),
            ScriptValue::String("example.com".to_owned())
        );
    }

    #[test]
    fn should_serialize_userinfo_per_the_probe_shapes() {
        // The P/Q/D/R2 href shapes: the colon rides only with a
        // non-empty password; an empty userinfo drops the `@`.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.__p = new URL('https://user:@example.com').href; \
                 window.__q = new URL('https://:pass@example.com').href; \
                 window.__d = new URL('https://@example.com').href; \
                 window.__r = new URL('https://:@example.com').href;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__p").expect("valid source"),
            ScriptValue::String("https://user@example.com/".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__q").expect("valid source"),
            ScriptValue::String("https://:pass@example.com/".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__d").expect("valid source"),
            ScriptValue::String("https://example.com/".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__r").expect("valid source"),
            ScriptValue::String("https://example.com/".to_owned())
        );
    }

    #[test]
    fn should_expose_empty_username_and_password_when_userinfo_is_absent() {
        // The C/D shapes: no userinfo reads both components empty.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var u = new URL('https://example.com/'); \
                 window.__username = u.username; \
                 window.__password = u.password;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__username").expect("valid source"),
            ScriptValue::String(String::new())
        );
        assert_eq!(
            engine.evaluate("window.__password").expect("valid source"),
            ScriptValue::String(String::new())
        );
    }

    #[test]
    fn should_inherit_userinfo_when_resolving_against_a_base_with_userinfo() {
        // The K/L probe shapes ride the realm constructor's base path.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "window.__path = new URL('/x', 'https://user:pass@example.com').href; \
                 window.__frag = new URL('#f', 'https://user:pass@example.com').href; \
                 window.__rel = new URL('//other.com', 'https://user:pass@example.com').href;",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__path").expect("valid source"),
            ScriptValue::String("https://user:pass@example.com/x".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__frag").expect("valid source"),
            ScriptValue::String("https://user:pass@example.com/#f".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__rel").expect("valid source"),
            ScriptValue::String("https://other.com/".to_owned()),
            "a scheme-relative reference takes a fresh authority (the L shape)"
        );
    }

    #[test]
    fn should_fail_closed_on_a_tampered_username_or_password_component() {
        // The D56 tamper class on the new hidden components: a
        // non-string (including null — the components are always strings)
        // fails closed rather than failing the read.
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "var u = new URL('https://user:pass@example.com/'); \
             u.__rowser_script_url_username = 42; \
             u.username;",
            "var u = new URL('https://user:pass@example.com/'); \
             u.__rowser_script_url_password = {}; \
             u.password;",
            "var u = new URL('https://user:pass@example.com/'); \
             u.__rowser_script_url_username = null; \
             u.username;",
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

    // ---- D124: the URL setter surface (the probe-measured shapes) ----

    /// The D124 probe base URL every setter shape below was measured
    /// against: `https://example.com:8443/a/b?q=1#top`.
    const SETTER_BASE: &str = "https://example.com:8443/a/b?q=1#top";

    #[test]
    fn should_set_href_by_reparsing_an_absolute_url() {
        // The A probe shape: the href setter re-parses the value as an
        // absolute url (no base) and replaces every component.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(&format!(
                "var u = new URL('{SETTER_BASE}'); \
                 u.href = 'https://other.com/x'; \
                 window.__href = u.href;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__href").expect("valid source"),
            ScriptValue::String("https://other.com/x".to_owned())
        );
    }

    #[test]
    fn should_throw_when_the_href_setter_receives_an_unparseable_url() {
        // The href setter has no base: a relative, malformed, or empty
        // value is a value error (the browser's TypeError shape).
        let mut engine = JsEngine::new().expect("the engine builds");
        for value in ["'/rel'", "'not a url'", "''"] {
            let source =
                format!("var u = new URL('{SETTER_BASE}'); u.href = {value}; window.__x = 1;");
            let error = engine
                .evaluate(&source)
                .expect_err(&format!("u.href = {value} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_set_the_protocol_and_keep_the_other_components() {
        // The protocol probe shapes: the colon is optional and the other
        // components ride unchanged (the port 8443 is non-default for
        // both http and https, so it rides).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(&format!(
                "var u = new URL('{SETTER_BASE}'); \
                 u.protocol = 'http:'; \
                 window.__protocol = u.protocol; \
                 window.__href = u.href;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__protocol").expect("valid source"),
            ScriptValue::String("http:".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__href").expect("valid source"),
            ScriptValue::String("http://example.com:8443/a/b?q=1#top".to_owned())
        );
        engine
            .evaluate(&format!(
                "var v = new URL('{SETTER_BASE}'); \
                 v.protocol = 'ftp'; \
                 window.__ftp = v.protocol;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__ftp").expect("valid source"),
            ScriptValue::String("ftp:".to_owned())
        );
    }

    #[test]
    fn should_ignore_an_invalid_protocol_value() {
        // The protocol.bad probe shape: a value that is not a valid
        // scheme is a silent no-op (the url is unchanged, no throw).
        let mut engine = JsEngine::new().expect("the engine builds");
        for value in ["'ht tp'", "''", "'http!'"] {
            let source = format!(
                "var u = new URL('{SETTER_BASE}'); u.protocol = {value}; window.__p = u.protocol;"
            );
            engine.evaluate(&source).expect("valid source");
            assert_eq!(
                engine.evaluate("window.__p").expect("valid source"),
                ScriptValue::String("https:".to_owned()),
                "u.protocol = {value} must be a no-op"
            );
        }
    }

    #[test]
    fn should_percent_encode_the_username_and_password_setters() {
        // The username/password probe shapes: the value rides the D123
        // userinfo percent-encode set (space -> %20) and the href
        // serialization carries the userinfo.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(&format!(
                "var u = new URL('{SETTER_BASE}'); \
                 u.username = 'us er'; \
                 window.__username = u.username; \
                 window.__href = u.href;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__username").expect("valid source"),
            ScriptValue::String("us%20er".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__href").expect("valid source"),
            ScriptValue::String("https://us%20er@example.com:8443/a/b?q=1#top".to_owned())
        );
        engine
            .evaluate(&format!(
                "var v = new URL('{SETTER_BASE}'); \
                 v.password = 'pass'; \
                 window.__password = v.password; \
                 window.__href2 = v.href;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__password").expect("valid source"),
            ScriptValue::String("pass".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__href2").expect("valid source"),
            ScriptValue::String("https://:pass@example.com:8443/a/b?q=1#top".to_owned())
        );
    }

    #[test]
    fn should_set_the_host_with_its_optional_port() {
        // The host probe shapes: a value port overrides, and a value
        // without a port keeps the current port (host.upper2).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(&format!(
                "var u = new URL('{SETTER_BASE}'); \
                 u.host = 'other.com:9000'; \
                 window.__host = u.host; \
                 window.__hostname = u.hostname; \
                 window.__port = u.port;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__host").expect("valid source"),
            ScriptValue::String("other.com:9000".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__hostname").expect("valid source"),
            ScriptValue::String("other.com".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__port").expect("valid source"),
            ScriptValue::String("9000".to_owned())
        );
        engine
            .evaluate(&format!(
                "var v = new URL('{SETTER_BASE}'); \
                 v.host = 'OTHER.com'; \
                 window.__host2 = v.host;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__host2").expect("valid source"),
            ScriptValue::String("other.com:8443".to_owned()),
            "a host value without a port keeps the current port"
        );
    }

    #[test]
    fn should_ride_the_probe_measured_host_value_port_shapes() {
        // The leg-119 host value-port probe shapes (the D124 recorded
        // unprobed item — settled aligned): an empty value port keeps the
        // current port (H1), a zero value port sets 0 (H2), and a
        // zero-padded value port parses as a decimal (H6).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(&format!(
                "var u = new URL('{SETTER_BASE}'); \
                 u.host = 'other.com:'; \
                 window.__host = u.host; \
                 window.__port = u.port;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__host").expect("valid source"),
            ScriptValue::String("other.com:8443".to_owned()),
            "an empty value port keeps the current port (the H1 shape)"
        );
        assert_eq!(
            engine.evaluate("window.__port").expect("valid source"),
            ScriptValue::String("8443".to_owned())
        );
        engine
            .evaluate(&format!(
                "var v = new URL('{SETTER_BASE}'); \
                 v.host = 'other.com:0'; \
                 window.__host2 = v.host; \
                 window.__port2 = v.port;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__host2").expect("valid source"),
            ScriptValue::String("other.com:0".to_owned()),
            "a zero value port sets port 0 (the H2 shape)"
        );
        assert_eq!(
            engine.evaluate("window.__port2").expect("valid source"),
            ScriptValue::String("0".to_owned())
        );
        engine
            .evaluate(&format!(
                "var w = new URL('{SETTER_BASE}'); \
                 w.host = 'other.com:0080'; \
                 window.__port3 = w.port;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__port3").expect("valid source"),
            ScriptValue::String("80".to_owned()),
            "a zero-padded value port parses as a decimal (the H6 shape)"
        );
    }

    #[test]
    fn should_fail_closed_on_the_host_special_char_content_gate() {
        // The leg-119 host/hostname content-gate shapes: the realm rides
        // the strict normalize_host gate (a special char is a TypeError —
        // the D56/D90 fail-closed posture). The browser diverges in kind
        // (the probe's measured shapes: a space encodes, `|`/`@` no-op,
        // an IDN punycode, an empty value no-ops, an apostrophe rides —
        // recorded, not modeled; the D65 no-IDNA posture stands).
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            format!("var u = new URL('{SETTER_BASE}'); u.host = 'exa mple.com';"),
            format!("var u = new URL('{SETTER_BASE}'); u.host = 'exa|mple.com';"),
            format!("var u = new URL('{SETTER_BASE}'); u.host = 'exa\u{e4}mple.com';"),
            format!("var u = new URL('{SETTER_BASE}'); u.host = 'exa%zz.com';"),
            format!("var u = new URL('{SETTER_BASE}'); u.host = '';"),
            format!(
                "var u = new URL('{SETTER_BASE}'); \
                 u.host = 'exa' + String.fromCharCode(39) + 'mple.com';"
            ),
            format!("var v = new URL('{SETTER_BASE}'); v.hostname = 'exa mple.com';"),
        ] {
            let error = engine
                .evaluate(&source)
                .expect_err(&format!("{source} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_set_the_hostname_and_lowercase_it() {
        // The hostname.upper probe shape: the host lowercases and the
        // current port rides.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(&format!(
                "var u = new URL('{SETTER_BASE}'); \
                 u.hostname = 'OTHER.com'; \
                 window.__hostname = u.hostname; \
                 window.__port = u.port;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__hostname").expect("valid source"),
            ScriptValue::String("other.com".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__port").expect("valid source"),
            ScriptValue::String("8443".to_owned())
        );
    }

    #[test]
    fn should_set_or_clear_the_port() {
        // The port.num / port.empty probe shapes.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(&format!(
                "var u = new URL('{SETTER_BASE}'); \
                 u.port = '9000'; \
                 window.__port = u.port; \
                 window.__href = u.href;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__port").expect("valid source"),
            ScriptValue::String("9000".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__href").expect("valid source"),
            ScriptValue::String("https://example.com:9000/a/b?q=1#top".to_owned())
        );
        engine
            .evaluate(&format!(
                "var v = new URL('{SETTER_BASE}'); \
                 v.port = ''; \
                 window.__port2 = v.port; \
                 window.__href2 = v.href;"
            ))
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__port2").expect("valid source"),
            ScriptValue::String(String::new())
        );
        assert_eq!(
            engine.evaluate("window.__href2").expect("valid source"),
            ScriptValue::String("https://example.com/a/b?q=1#top".to_owned())
        );
    }

    #[test]
    fn should_ignore_an_invalid_port_value() {
        // The port.bad2 / port.over65535 probe shapes: a non-numeric or
        // out-of-range port is a silent no-op (the url is unchanged). The
        // signed `'+12'` rides the realm's strict plain-decimal gate (a
        // port is digits only — no sign), so it is a no-op too even though
        // `u16::from_str` would accept the leading plus. The leg-119
        // probe measured the browser's exact rule (a leading ASCII digit
        // run — `'80.0'`/`'8e1'`/`'80 '` ride coerced in the browser);
        // the realm's strict gate diverges on those trailing-garbage
        // shapes (recorded, not modeled — the D124 fail-closed posture
        // stands), so they pin the realm's no-op here too.
        let mut engine = JsEngine::new().expect("the engine builds");
        for value in [
            "'abc'", "'99999'", "'-1'", "'+12'", "'80.0'", "'8e1'", "'0x50'", "'1e2'", "'80 '",
            "'80\\t'", "'80\\n'",
        ] {
            let source =
                format!("var u = new URL('{SETTER_BASE}'); u.port = {value}; window.__p = u.port;");
            engine.evaluate(&source).expect("valid source");
            assert_eq!(
                engine.evaluate("window.__p").expect("valid source"),
                ScriptValue::String("8443".to_owned()),
                "u.port = {value} must be a no-op"
            );
        }
    }

    #[test]
    fn should_ride_the_probe_measured_port_edge_shapes() {
        // The leg-119 port-gate probe shapes that align with the
        // browser: zero sets port 0 (P1), zero-padding parses as a
        // decimal (P2), the u16 maximum sets (P4), the maximum+1 is a
        // no-op (P5), and a leading space is a no-op (P9 — the realm's
        // digits-only gate and the browser's leading-digit-run rule
        // agree that a leading non-digit rejects the value).
        let mut engine = JsEngine::new().expect("the engine builds");
        for (value, expected) in [("'0'", "0"), ("'00080'", "80"), ("'65535'", "65535")] {
            let source =
                format!("var u = new URL('{SETTER_BASE}'); u.port = {value}; window.__p = u.port;");
            engine.evaluate(&source).expect("valid source");
            assert_eq!(
                engine.evaluate("window.__p").expect("valid source"),
                ScriptValue::String(expected.to_owned()),
                "u.port = {value} must set {expected}"
            );
        }
        for value in ["'65536'", "' 80'"] {
            let source =
                format!("var u = new URL('{SETTER_BASE}'); u.port = {value}; window.__p = u.port;");
            engine.evaluate(&source).expect("valid source");
            assert_eq!(
                engine.evaluate("window.__p").expect("valid source"),
                ScriptValue::String("8443".to_owned()),
                "u.port = {value} must be a no-op"
            );
        }
    }

    #[test]
    fn should_set_the_pathname_with_a_leading_slash_and_dot_resolution() {
        // The pathname probe shapes: an absolute value rides, a relative
        // value gains a leading slash, dot segments resolve, and the
        // empty value normalizes to `/`. The query and fragment ride.
        let mut engine = JsEngine::new().expect("the engine builds");
        let cases = [
            ("'/x/y'", "/x/y", "https://example.com:8443/x/y?q=1#top"),
            ("'rel'", "/rel", "https://example.com:8443/rel?q=1#top"),
            ("'../x'", "/x", "https://example.com:8443/x?q=1#top"),
            ("'./x'", "/x", "https://example.com:8443/x?q=1#top"),
            ("''", "/", "https://example.com:8443/?q=1#top"),
        ];
        for (value, expected_pathname, expected_href) in cases {
            let source = format!(
                "var u = new URL('{SETTER_BASE}'); \
                 u.pathname = {value}; \
                 window.__pathname = u.pathname; \
                 window.__href = u.href;"
            );
            engine.evaluate(&source).expect("valid source");
            assert_eq!(
                engine.evaluate("window.__pathname").expect("valid source"),
                ScriptValue::String(expected_pathname.to_owned()),
                "u.pathname = {value}"
            );
            assert_eq!(
                engine.evaluate("window.__href").expect("valid source"),
                ScriptValue::String(expected_href.to_owned()),
                "u.pathname = {value} href"
            );
        }
    }

    #[test]
    fn should_set_or_clear_the_search() {
        // The search probe shapes: the leading `?` is optional, the empty
        // value clears the query, and the fragment rides.
        let mut engine = JsEngine::new().expect("the engine builds");
        let cases = [
            ("'x=2'", "?x=2", "https://example.com:8443/a/b?x=2#top"),
            ("'?x=2'", "?x=2", "https://example.com:8443/a/b?x=2#top"),
            ("''", "", "https://example.com:8443/a/b#top"),
        ];
        for (value, expected_search, expected_href) in cases {
            let source = format!(
                "var u = new URL('{SETTER_BASE}'); \
                 u.search = {value}; \
                 window.__search = u.search; \
                 window.__href = u.href;"
            );
            engine.evaluate(&source).expect("valid source");
            assert_eq!(
                engine.evaluate("window.__search").expect("valid source"),
                ScriptValue::String(expected_search.to_owned()),
                "u.search = {value}"
            );
            assert_eq!(
                engine.evaluate("window.__href").expect("valid source"),
                ScriptValue::String(expected_href.to_owned()),
                "u.search = {value} href"
            );
        }
    }

    #[test]
    fn should_set_or_clear_the_hash() {
        // The hash probe shapes: the leading `#` is optional, the empty
        // value clears the fragment, and the query rides.
        let mut engine = JsEngine::new().expect("the engine builds");
        let cases = [
            ("'#z'", "#z", "https://example.com:8443/a/b?q=1#z"),
            ("'z'", "#z", "https://example.com:8443/a/b?q=1#z"),
            ("''", "", "https://example.com:8443/a/b?q=1"),
        ];
        for (value, expected_hash, expected_href) in cases {
            let source = format!(
                "var u = new URL('{SETTER_BASE}'); \
                 u.hash = {value}; \
                 window.__hash = u.hash; \
                 window.__href = u.href;"
            );
            engine.evaluate(&source).expect("valid source");
            assert_eq!(
                engine.evaluate("window.__hash").expect("valid source"),
                ScriptValue::String(expected_hash.to_owned()),
                "u.hash = {value}"
            );
            assert_eq!(
                engine.evaluate("window.__href").expect("valid source"),
                ScriptValue::String(expected_href.to_owned()),
                "u.hash = {value} href"
            );
        }
    }

    #[test]
    fn should_fail_closed_when_a_setter_receives_a_non_string() {
        // The D90 string-gate posture: a non-string value is a
        // TypeError (the browser's Web IDL coercion is recorded as a
        // divergence — the probe's search.num shape).
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            format!("var u = new URL('{SETTER_BASE}'); u.search = 42;"),
            format!("var u = new URL('{SETTER_BASE}'); u.href = 42;"),
            format!("var u = new URL('{SETTER_BASE}'); u.port = 42;"),
            format!("var u = new URL('{SETTER_BASE}'); u.hostname = 42;"),
        ] {
            let error = engine
                .evaluate(&source)
                .expect_err(&format!("{source} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_fail_closed_when_a_setter_runs_on_a_tampered_receiver() {
        // The D56 tamper class on the setter path: a setter reads the
        // hidden components before writing, so a tampered receiver fails
        // closed rather than corrupting the state.
        let mut engine = JsEngine::new().expect("the engine builds");
        let source = format!(
            "var u = new URL('{SETTER_BASE}'); \
             u.__rowser_script_url_host = 42; \
             u.hostname = 'other.com';"
        );
        let error = engine
            .evaluate(&source)
            .expect_err("the tampered receiver must fail closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "{source} expected a runtime error, got {error:?}"
        );
    }
}
