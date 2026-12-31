//! The fetch glue v0: the `fetch` global over a hidden fetch queue and the
//! typed drain/settle seam the windowed tick bridges to `Client::fetch`
//! (docs/decisions.md D75, leg 67; the XHR surface rides the same queue —
//! D76, leg 68; the request headers ride the queue too — D89, leg 81;
//! the response's headers ride the settle — D90, leg 82; the `Headers`
//! class object rides both surfaces — D91, leg 83).
//!
//! The seam's shape follows the D56/D57/D58 hidden-store discipline: `fetch`
//! is a non-constructible global over a hidden fetch store (nextId/entries),
//! a call queues a typed request (url/method/body) next to the promise's
//! resolve/reject functions, and the host drains the queue — the windowed
//! tick takes the pending requests, rides the net stack's synchronous
//! `Client::fetch` (the D65/D66 policy: cookies, redirects), and settles
//! each promise through [`JsEngine::settle_fetch`]. `Client::fetch` is
//! synchronous while Boa promises are async: the queue + settle seam is the
//! bridge — the fetch shape is async (a promise), the transport is sync, and
//! the event loop (D56 + the D74 tick) drives both.
//!
//! Every failure stays fail-closed on the [`ScriptError`](crate::ScriptError)
//! taxonomy — nothing panics, and no vendored-engine type crosses this
//! crate's API. The recorded v0 refinements live in D75.

use boa_engine::{
    Context, JsArgs, JsError, JsObject, JsResult, JsString, JsSymbol, JsValue, NativeFunction,
    object::{
        FunctionObjectBuilder, ObjectInitializer,
        builtins::{JsArray, JsPromise},
    },
    property::{Attribute, PropertyKey},
};

use crate::dom::{MAX_WALK_STEPS, type_error};
use crate::engine::{JsEngine, ScriptError, classify};

/// Maps a vendored-engine failure onto the seam taxonomy (the D56/D73
/// call-site posture — every binding owns every error it maps).
fn seam_error(error: JsError) -> ScriptError {
    classify(&error)
}

/// The hidden global property carrying the fetch store (nextId/entries).
/// Page script could inspect or tamper with it — the v0 realm has no
/// isolation beyond the seam (the D56 recorded class).
const STORE_PROPERTY: &str = "__rowser_script_fetch_store";

/// The hidden property on a settled response object carrying its body
/// string (what [`text`](response_text_shim) resolves with).
const RESPONSE_BODY_PROPERTY: &str = "__rowser_script_fetch_response_body";

/// Installs the fetch store and the `fetch` global into a fresh realm.
/// Called from [`JsEngine::new`](crate::JsEngine::new); fail-closed — a
/// construction failure is a [`ScriptError::Engine`].
pub(crate) fn install(context: &mut Context) -> Result<(), ScriptError> {
    let entries = ObjectInitializer::new(context).build();
    let store = ObjectInitializer::new(context)
        .property(JsString::from("nextId"), 1u32, Attribute::all())
        .property(JsString::from("entries"), entries, Attribute::all())
        .build();
    context
        .global_object()
        .set(JsString::from(STORE_PROPERTY), store, true, context)
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    context
        .register_global_builtin_callable(
            JsString::from("fetch"),
            1,
            NativeFunction::from_fn_ptr(fetch_shim),
        )
        .map_err(|error| ScriptError::Engine(error.to_string()))?;
    Ok(())
}

/// One queued fetch request as typed seam data (D75): the host drains the
/// queue, rides the net stack, and settles the request's promise. The
/// callbacks never cross the seam — `settle_fetch` resolves them inside the
/// realm by id. The queue carries XHR entries too (D76 — the same typed
/// request, settled over the realm-side instance instead of a promise).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingFetch {
    /// The queue id (registration order, from the store's `nextId`).
    pub id: u32,
    /// The request URL, verbatim as the page passed it (the v0 gate admits
    /// absolute `http:`/`https:` URLs case-insensitively; the host parses
    /// the rest — a parse failure settles the fetch as a network error).
    pub url: String,
    /// The method token as given (default `GET`; the v0 token gate admits
    /// HTTP token characters only — the request-injection class).
    pub method: String,
    /// The request body bytes (empty for the default; the v0 init admits
    /// string bodies only).
    pub body: Vec<u8>,
    /// The request header pairs in registration order (leg 81, D89):
    /// the init's `headers` — the record, array-of-pairs, or
    /// Headers-instance shape (the D91 form) — or empty. The drain
    /// rides them onto the wire request in order (the D81 simplicity
    /// gate reads them; the cross-origin `Origin` header joins after
    /// the page's headers).
    pub headers: Vec<(String, String)>,
}

/// The outcome of one fetch attempt (D75): the host settles each queued
/// request with either a response (status/final URL/body — the net stack's
/// redirect chain already followed) or a network error (the rendered net
/// stack failure — the promise rejects with a realm `Error`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchOutcome {
    /// The response half: the status code, the final URL after redirects,
    /// the complete body bytes, and the response headers (the D90 ride —
    /// the v0 seam decodes the body lossily to UTF-8 for `text()` —
    /// encoding sniffing is recorded).
    Response {
        /// The status code, reported verbatim.
        status: u16,
        /// The final URL after the redirect chain.
        url: String,
        /// The complete response body.
        body: Vec<u8>,
        /// The response headers in wire order (the D90 ride — the fetch
        /// response exposes them as a `Headers` instance (the D91 class
        /// surface); the XHR settle stores them on the instance's hidden
        /// response list).
        headers: Vec<(String, String)>,
    },
    /// The network-error half: the rendered failure message the promise
    /// rejects with (the transport/codec/URL class — the D66 taxonomy
    /// rides through as a string; the typed variants stay host-side).
    NetworkError {
        /// The rendered failure message.
        message: String,
    },
}

impl JsEngine {
    /// The queued fetch requests in registration order (D75) — the host
    /// drain's snapshot. The read is a **snapshot, not a take**: entries
    /// stay queued until [`settle_fetch`](JsEngine::settle_fetch) consumes
    /// them. Malformed entries (a non-object value, an unreadable field)
    /// are skipped rather than reported — the D56 skip posture (the store
    /// is host-written and page-tampering is a recorded refinement); a
    /// malformed store fails closed (the D56 class).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::JsEngine;
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine
    ///     .evaluate("fetch('http://example.com/api');")
    ///     .expect("valid source");
    /// let pending = engine.pending_fetches().expect("the scan resolves");
    /// assert_eq!(pending.len(), 1);
    /// assert_eq!(pending[0].url, "http://example.com/api");
    /// assert_eq!(pending[0].method, "GET");
    /// assert!(pending[0].headers.is_empty());
    /// ```
    ///
    /// The init's `headers` ride the queue (leg 81, D89):
    ///
    /// ```
    /// use rowser_script::JsEngine;
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine
    ///     .evaluate(
    ///         "fetch('http://example.com/api', \
    ///          { headers: { 'X-Token': 'abc' } });",
    ///     )
    ///     .expect("valid source");
    /// let pending = engine.pending_fetches().expect("the scan resolves");
    /// assert_eq!(
    ///     pending[0].headers,
    ///     vec![("X-Token".to_owned(), "abc".to_owned())]
    /// );
    /// ```
    pub fn pending_fetches(&mut self) -> Result<Vec<PendingFetch>, ScriptError> {
        let context = &mut self.context;
        let store = fetch_store(context).map_err(seam_error)?;
        let entries = fetch_entries(&store, context).map_err(seam_error)?;
        let mut read = Vec::new();
        for key in entries.own_property_keys(context).map_err(seam_error)? {
            let id = match &key {
                PropertyKey::Index(index) => index.get(),
                PropertyKey::String(text) => match text.to_std_string_lossy().parse::<u32>() {
                    Ok(id) => id,
                    Err(_) => continue,
                },
                PropertyKey::Symbol(_) => continue,
            };
            let entry = match entries
                .get(JsString::from(id.to_string()), context)
                .map_err(seam_error)?
                .as_object()
            {
                Some(entry) => entry,
                None => continue,
            };
            // A malformed field skips the entry (the D56 scan posture).
            let (Some(url), Some(method), Some(body)) = (
                string_field(&entry, "url", context).map_err(seam_error)?,
                string_field(&entry, "method", context).map_err(seam_error)?,
                string_field(&entry, "body", context).map_err(seam_error)?,
            ) else {
                continue;
            };
            // The headers field (leg 81, D89): absent is the empty shape;
            // a malformed value skips the entry (the D56 tamper class).
            let Some(headers) = read_entry_header_pairs(&entry, context).map_err(seam_error)?
            else {
                continue;
            };
            read.push(PendingFetch {
                id,
                url,
                method,
                body: body.into_bytes(),
                headers,
            });
        }
        // Registration order: the store's keys are numeric strings, which
        // surface in ascending index order — sort explicitly so the drain
        // order stays deterministic regardless of the key shape.
        read.sort_by_key(|fetch| fetch.id);
        Ok(read)
    }

    /// Settles one queued request (D75 + the D76 kind dispatch): consumes
    /// the entry and, for a fetch entry, resolves its promise with the
    /// response object (status/ok/url + `text()`) or rejects it with a
    /// realm `Error` carrying the network-error message; for an XHR entry
    /// (D76), settles the realm-side instance ([`xhr::settle_entry`]).
    /// The promise jobs the settle enqueues ride the caller's
    /// [`run_jobs`](JsEngine::run_jobs) checkpoint (the event-loop order —
    /// the D74 tick drains them after the settle pass).
    ///
    /// Fail-closed: an id the queue does not carry (never queued, or
    /// already settled) is a [`ScriptError::Engine`] — the entry is
    /// consumed **before** the callback runs (the D56 timer posture: a
    /// settling failure spends the entry like a browser's task).
    ///
    /// # Examples
    ///
    /// ```
    /// use rowser_script::{FetchOutcome, JsEngine, ScriptValue};
    ///
    /// let mut engine = JsEngine::new().expect("the engine builds");
    /// engine
    ///     .evaluate(
    ///         "fetch('http://example.com/api').then(function (r) { \
    ///          window.__status = r.status; });",
    ///     )
    ///     .expect("valid source");
    /// let pending = engine.pending_fetches().expect("the scan resolves");
    /// engine
    ///     .settle_fetch(
    ///         pending[0].id,
    ///         FetchOutcome::Response {
    ///             status: 200,
    ///             url: "http://example.com/api".to_owned(),
    ///             body: b"hi".to_vec(),
    ///             headers: Vec::new(),
    ///         },
    ///     )
    ///     .expect("the settle resolves");
    /// engine.run_jobs().expect("the jobs flush");
    /// assert_eq!(
    ///     engine.evaluate("window.__status").expect("valid source"),
    ///     ScriptValue::Number(200.0),
    /// );
    /// ```
    pub fn settle_fetch(&mut self, id: u32, outcome: FetchOutcome) -> Result<(), ScriptError> {
        let context = &mut self.context;
        let store = fetch_store(context).map_err(seam_error)?;
        let entries = fetch_entries(&store, context).map_err(seam_error)?;
        let key = JsString::from(id.to_string());
        let entry = match entries
            .get(key.clone(), context)
            .map_err(seam_error)?
            .as_object()
        {
            Some(entry) => entry,
            None => {
                return Err(ScriptError::Engine(format!(
                    "no pending fetch with id {id}"
                )));
            }
        };
        // Consume before settling (the D56 timer posture).
        entries
            .delete_property_or_throw(key, context)
            .map_err(seam_error)?;
        // The entry's kind (D76): the queue carries fetch entries (the
        // promise settle above) and XHR entries (the instance settle).
        // A missing or unknown kind is the fetch shape (the store is
        // host-written; the D56 skip class does not apply to a settle —
        // the dispatch defaults fail closed through the promise path).
        let kind = entry
            .get(JsString::from("kind"), context)
            .map_err(seam_error)?;
        if kind
            .as_string()
            .map(|text| text.to_std_string_lossy() == "xhr")
            .unwrap_or(false)
        {
            return crate::xhr::settle_entry(context, &entry, outcome).map_err(seam_error);
        }
        match outcome {
            FetchOutcome::Response {
                status,
                url,
                body,
                headers,
            } => {
                let response = build_response_object(context, status, &url, &body, &headers)
                    .map_err(seam_error)?;
                let resolve = entry
                    .get(JsString::from("resolve"), context)
                    .map_err(seam_error)?;
                let resolve = resolve
                    .as_callable()
                    .ok_or_else(|| {
                        JsError::from_native(
                            boa_engine::JsNativeError::typ()
                                .with_message("a queued fetch's resolve is no longer callable"),
                        )
                    })
                    .map_err(seam_error)?;
                resolve
                    .call(&JsValue::undefined(), &[response.into()], context)
                    .map_err(seam_error)?;
            }
            FetchOutcome::NetworkError { message } => {
                let error = build_error_object(context, &message).map_err(seam_error)?;
                let reject = entry
                    .get(JsString::from("reject"), context)
                    .map_err(seam_error)?;
                let reject = reject
                    .as_callable()
                    .ok_or_else(|| {
                        JsError::from_native(
                            boa_engine::JsNativeError::typ()
                                .with_message("a queued fetch's reject is no longer callable"),
                        )
                    })
                    .map_err(seam_error)?;
                reject
                    .call(&JsValue::undefined(), &[error.into()], context)
                    .map_err(seam_error)?;
            }
        }
        Ok(())
    }
}

/// The `fetch(url[, init])` global (D75): gates the URL (a string, an
/// absolute `http:`/`https:` URL — the ASCII case-insensitive prefix check;
/// the v0 absolute-only posture) and the init dict (`method` a valid HTTP
/// token, `body` a string), queues the typed request next to the promise's
/// resolve/reject functions, and returns the promise. Fail-closed: every
/// gate failure is a native `TypeError` (the browser shape).
fn fetch_shim(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let url = require_url_string(args.get_or_undefined(0).clone(), "fetch")?;
    let (method, body, headers) = read_init(args.get_or_undefined(1).clone(), context)?;

    let (promise, resolvers) = JsPromise::new_pending(context);
    let store = fetch_store(context)?;
    let next_id = read_next_id(&store, context)?;
    // The headers property rides the entry (leg 81, D89) — built before
    // the initializer chain so the context borrows stay disjoint.
    let headers_value = build_pair_array(&headers, context)?;
    let entry = ObjectInitializer::new(context)
        .property(
            JsString::from("url"),
            JsValue::from(JsString::from(url)),
            Attribute::all(),
        )
        .property(
            JsString::from("method"),
            JsValue::from(JsString::from(method)),
            Attribute::all(),
        )
        .property(
            JsString::from("body"),
            JsValue::from(JsString::from(body)),
            Attribute::all(),
        )
        .property(JsString::from("headers"), headers_value, Attribute::all())
        .property(
            JsString::from("kind"),
            JsValue::from(JsString::from("fetch")),
            Attribute::all(),
        )
        .property(
            JsString::from("resolve"),
            JsValue::from(resolvers.resolve),
            Attribute::all(),
        )
        .property(
            JsString::from("reject"),
            JsValue::from(resolvers.reject),
            Attribute::all(),
        )
        .build();
    let id = next_id;
    let incremented = id.checked_add(1).ok_or_else(|| {
        JsError::from_native(
            boa_engine::JsNativeError::typ().with_message("the fetch id space is exhausted"),
        )
    })?;
    let entries = fetch_entries(&store, context)?;
    entries.set(JsString::from(id.to_string()), entry, true, context)?;
    store.set(
        JsString::from("nextId"),
        JsValue::from(incremented),
        true,
        context,
    )?;
    Ok(promise.into())
}

/// The `response.text()` method: resolves with the response's body string
/// (the hidden body property — the settle wrote it). Fail-closed on a
/// foreign `this` or a malformed body (the D58/D56 class).
fn response_text_shim(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let object = this
        .as_object()
        .ok_or_else(|| type_error("Response.text must be called on a response"))?;
    let body = object.get(JsString::from(RESPONSE_BODY_PROPERTY), context)?;
    if !body.is_string() {
        return Err(type_error("the response body is malformed"));
    }
    let promise = JsPromise::resolve(body, context)?;
    Ok(promise.into())
}

/// The URL gate: a string value whose ASCII case-insensitive prefix is
/// `http://` or `https://` (the v0 absolute-only posture — relative URLs
/// and other schemes are `TypeError` shapes, the browser shape for an
/// unsupported URL). The string rides verbatim; the host parses it.
/// `who` names the receiver in the failure message (the D76 call sites:
/// `fetch` and `XMLHttpRequest.open`).
pub(crate) fn require_url_string(value: JsValue, who: &str) -> JsResult<String> {
    if !value.is_string() {
        return Err(type_error(format!("{who} expects a URL string")));
    }
    let url = value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default();
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(type_error(format!("{who} expects an absolute http(s) URL")));
    }
    Ok(url)
}

/// The init dict's typed read shape (D75 + the D89 headers): the method
/// token, the body string, and the header pairs in registration order.
type InitShape = (String, String, Vec<(String, String)>);

/// The init gate (D75 v0 subset + the D89 headers): `undefined`/`null`
/// default to (`GET`, empty body, no headers); an object reads `method`
/// (a valid HTTP token string, default `GET`), `body` (a string, default
/// empty), and `headers` (the D89 pair shapes, default empty). Every
/// other shape is a `TypeError` — including a method token carrying
/// whitespace/CRLF (the request-injection class never rides the wire).
fn read_init(value: JsValue, context: &mut Context) -> JsResult<InitShape> {
    if value.is_undefined() || value.is_null() {
        return Ok(("GET".to_owned(), String::new(), Vec::new()));
    }
    let object = value
        .as_object()
        .ok_or_else(|| type_error("the fetch init must be an object"))?;
    let method = match object.get(JsString::from("method"), context)? {
        method if method.is_undefined() => "GET".to_owned(),
        method if method.is_string() => {
            let token = method
                .as_string()
                .map(|text| text.to_std_string_lossy())
                .unwrap_or_default();
            if !is_method_token(&token) {
                return Err(type_error("the fetch method token is invalid"));
            }
            token
        }
        _ => return Err(type_error("the fetch init method must be a string")),
    };
    let body = match object.get(JsString::from("body"), context)? {
        body if body.is_undefined() || body.is_null() => String::new(),
        body if body.is_string() => body
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default(),
        _ => return Err(type_error("the fetch init body must be a string")),
    };
    let headers = match object.get(JsString::from("headers"), context)? {
        headers if headers.is_undefined() || headers.is_null() => Vec::new(),
        headers => read_header_pairs(headers, context, "the fetch init headers")?,
    };
    Ok((method, body, headers))
}

/// The header-name gate (leg 81, D89): a non-empty RFC 9110 token — the
/// same tchar class as the method gate (the http1 codec's
/// `validate_header_name` shape; a name carrying separators or control
/// characters never rides the wire).
pub(crate) fn is_header_name(name: &str) -> bool {
    is_method_token(name)
}

/// The header-value gate (leg 81, D89): no control characters other than
/// tab (the http1 codec's `validate_header_value` shape — the CR/LF
/// injection class never rides the wire). Non-ASCII rides as UTF-8 bytes.
pub(crate) fn is_header_value(value: &str) -> bool {
    !value.chars().any(|c| (c as u32) < 0x20 && c != '\t')
}

/// Checks one header pair against the D89 gates. `who` names the surface
/// in the failure message (the `require_url_string` call-site posture).
pub(crate) fn check_header_pair(name: &str, value: &str, who: &str) -> JsResult<()> {
    if !is_header_name(name) {
        return Err(type_error(format!("{who}: the header name is invalid")));
    }
    if !is_header_value(value) {
        return Err(type_error(format!("{who}: the header value is invalid")));
    }
    Ok(())
}

/// The HeadersInit reader (leg 81, D89 + the D91 Headers-instance form):
/// the v0 subset — an array of two-string pairs or a record of string
/// keys/values first (the WHATWG conversion order), then a `Headers`
/// instance (the D91 closure of the D89 recorded refinement — its list
/// rides, re-gated at the calling boundary so a tampered hidden list
/// never rides ungated). Every pair passes the D89 gates at the realm
/// boundary — the injection class never reaches the wire. `who` names
/// the surface in the failure message (the `require_url_string`
/// call-site posture).
pub(crate) fn read_header_pairs(
    value: JsValue,
    context: &mut Context,
    who: &str,
) -> JsResult<Vec<(String, String)>> {
    let object = value.as_object().ok_or_else(|| {
        type_error(format!(
            "{who}: the headers must be an object, an array of pairs, or a Headers instance"
        ))
    })?;
    // The array shape first (the WHATWG conversion order): an array of
    // two-string pairs.
    if let Ok(array) = JsArray::from_object(object.clone()) {
        let mut pairs = Vec::new();
        for (name, value) in read_pair_array(&array, context)? {
            check_header_pair(&name, &value, who)?;
            pairs.push((name, value));
        }
        return Ok(pairs);
    }
    // The Headers-instance form (leg 83, D91): the marker check lives
    // in the headers module — a non-Headers object rides the record
    // path below.
    if let Some(pairs) = crate::headers::read_headers_instance(&object, context)? {
        for (name, value) in &pairs {
            check_header_pair(name, value, who)?;
        }
        return Ok(pairs);
    }
    // The iterable form (D126): a callable @@iterator rides as pairs —
    // the Map/Set/generator/iterator inits (the probe-measured browser
    // shape; the iterator form wins over the record form — the H9/U8
    // precedence).
    if let Some(pairs) = read_iterable_pairs(&object, context, who)? {
        for (name, value) in &pairs {
            check_header_pair(name, value, who)?;
        }
        return Ok(pairs);
    }
    // The record shape: own keys (the snapshot attribute walk's shape —
    // string keys, index keys as decimal, symbols skipped), string
    // values only.
    let mut pairs = Vec::new();
    for key in object.own_property_keys(context)? {
        let name = match key {
            PropertyKey::String(text) => text.to_std_string_lossy(),
            PropertyKey::Index(index) => index.get().to_string(),
            PropertyKey::Symbol(_) => continue,
        };
        let value = object.get(JsString::from(name.as_str()), context)?;
        if !value.is_string() {
            return Err(type_error(format!("{who}: the values must be strings")));
        }
        let value = value
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default();
        check_header_pair(&name, &value, who)?;
        pairs.push((name, value));
    }
    Ok(pairs)
}

/// Builds the entry's `headers` property: a `JsArray` of two-string pair
/// arrays (the shape [`read_entry_header_pairs`] scans back). Crate-visible:
/// the XHR `send` (D89) builds its entry's headers through the same shape.
pub(crate) fn build_pair_array(
    pairs: &[(String, String)],
    context: &mut Context,
) -> JsResult<JsValue> {
    let array = JsArray::new(context)?;
    for (name, value) in pairs {
        let pair = JsArray::new(context)?;
        pair.push(JsString::from(name.as_str()), context)?;
        pair.push(JsString::from(value.as_str()), context)?;
        array.push(JsObject::from(pair), context)?;
    }
    Ok(JsValue::from(JsObject::from(array)))
}

/// Reads one pair array (the `[name, value]` list shape) into typed
/// pairs. Fail-closed on a malformed member (the D56 class — the lists
/// are host-written). Crate-visible: the XHR `send` (D89) reads its
/// instance's header list through it.
pub(crate) fn read_pair_array(
    array: &JsArray,
    context: &mut Context,
) -> JsResult<Vec<(String, String)>> {
    let length = array.length(context)?;
    let mut pairs = Vec::new();
    for index in 0..length {
        let item = array.at(index as i64, context)?;
        pairs.push(pair_from_value(item, context)?);
    }
    Ok(pairs)
}

/// One pair member as typed pairs — the D89 gate: the member must be an
/// array of exactly two strings (the D56 fail-closed class). Crate-
/// visible: the iterable-init reader (D126) gates each yielded entry
/// through it.
pub(crate) fn pair_from_value(item: JsValue, context: &mut Context) -> JsResult<(String, String)> {
    let item_object = item
        .as_object()
        .ok_or_else(|| type_error("the header pair must be an array"))?;
    let item_array = JsArray::from_object(item_object)
        .map_err(|_| type_error("the header pair must be an array"))?;
    if item_array.length(context)? != 2 {
        return Err(type_error("the header pair must hold exactly two strings"));
    }
    let name = pair_string(&item_array, 0, context)?;
    let value = pair_string(&item_array, 1, context)?;
    Ok((name, value))
}

/// The iterable-init reader (D126 — the probe-measured browser shape):
/// an object carrying a callable `@@iterator` rides as a pair sequence —
/// the `Map`/`Set`/generator/iterator inits the browser converts as
/// pairs (the WHATWG sequence form of `HeadersInit`/
/// `URLSearchParamsInit`); the record path stays the fallback for plain
/// objects, and the iterator form wins over it (the probe-measured
/// precedence — the H9/U8 shapes). Returns `None` when the object
/// carries no `@@iterator` (the record path rides); a present but
/// non-callable `@@iterator` is a `TypeError` (the browser's
/// "@@iterator must be a callable" shape — the H16 probe). Every entry
/// rides the D89 pair gate (an array of exactly two strings — the
/// browser's string/non-array/length-mismatch entry shapes fail closed
/// in kind — the H3/H6/H8/H14/H15/H17 probes). The iteration is bounded
/// at `MAX_WALK_STEPS` (the D58 walk-cap posture — an infinite
/// generator fails closed instead of hanging the realm). Recorded
/// divergences: the browser's non-string member coercion (the
/// H7/H12/H13/H18 ToString shapes — the realm's strict gate stands,
/// the D90/D124 posture) and the browser's iterable non-array entries
/// (the F6/F7 Set/generator entry shapes — the D89 pair-gate subset
/// fails closed here).
pub(crate) fn read_iterable_pairs(
    object: &JsObject,
    context: &mut Context,
    who: &str,
) -> JsResult<Option<Vec<(String, String)>>> {
    let iterator_value = object.get(JsSymbol::iterator(), context)?;
    if iterator_value.is_undefined() {
        return Ok(None);
    }
    if !iterator_value.is_callable() {
        return Err(type_error(format!("{who}: @@iterator must be a callable")));
    }
    let iterator_fn = iterator_value
        .as_callable()
        .ok_or_else(|| type_error(format!("{who}: @@iterator must be a callable")))?;
    let iterator = iterator_fn.call(&JsValue::from(object.clone()), &[], context)?;
    let iterator_object = iterator
        .as_object()
        .ok_or_else(|| type_error(format!("{who}: the iterator step must produce an object")))?;
    let next_value = iterator_object.get(JsString::from("next"), context)?;
    if !next_value.is_callable() {
        return Err(type_error(format!(
            "{who}: the iterator's next must be callable"
        )));
    }
    let next_fn = next_value
        .as_callable()
        .ok_or_else(|| type_error(format!("{who}: the iterator's next must be callable")))?;
    let mut pairs = Vec::new();
    let mut finished = false;
    for _ in 0..MAX_WALK_STEPS {
        let step = next_fn.call(&iterator, &[], context)?;
        let step_object = step.as_object().ok_or_else(|| {
            type_error(format!("{who}: the iterator step must produce an object"))
        })?;
        let done = step_object.get(JsString::from("done"), context)?;
        if done.to_boolean() {
            finished = true;
            break;
        }
        let entry = step_object.get(JsString::from("value"), context)?;
        pairs.push(pair_from_value(entry, context)?);
    }
    if !finished {
        return Err(type_error(format!(
            "{who}: the iterable init did not finish within the step cap"
        )));
    }
    Ok(Some(pairs))
}

/// One pair member as an owned string. Fail-closed on a non-string
/// (the D56 class).
fn pair_string(array: &JsArray, index: i64, context: &mut Context) -> JsResult<String> {
    let value = array.at(index, context)?;
    if !value.is_string() {
        return Err(type_error("the header pair must hold exactly two strings"));
    }
    Ok(value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .unwrap_or_default())
}

/// One entry's `headers` field (leg 81, D89): `Some(pairs)` when the field
/// is absent (the empty shape) or well-formed; `None` skips the entry —
/// the field is present but malformed (the D56 tamper class; the scan's
/// skip posture extends to the new field).
fn read_entry_header_pairs(
    entry: &JsObject,
    context: &mut Context,
) -> JsResult<Option<Vec<(String, String)>>> {
    let value = entry.get(JsString::from("headers"), context)?;
    if value.is_undefined() {
        return Ok(Some(Vec::new()));
    }
    let object = match value.as_object() {
        Some(object) => object,
        None => return Ok(None),
    };
    let array = match JsArray::from_object(object) {
        Ok(array) => array,
        Err(_) => return Ok(None),
    };
    match read_pair_array(&array, context) {
        Ok(pairs) => Ok(Some(pairs)),
        Err(_) => Ok(None),
    }
}

/// The HTTP token gate (RFC 9110 `tchar`): a non-empty token of token
/// characters only — the method never carries separators or control
/// characters onto the wire. Crate-visible: the XHR `open` gate (D76)
/// rides the same class.
pub(crate) fn is_method_token(token: &str) -> bool {
    !token.is_empty()
        && token.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '!' | '#'
                        | '$'
                        | '%'
                        | '&'
                        | '\''
                        | '*'
                        | '+'
                        | '-'
                        | '.'
                        | '^'
                        | '_'
                        | '`'
                        | '|'
                        | '~'
                )
        })
}

/// Builds the realm response object for a settled response (D75 v0 +
/// the D90/D91 headers): `status`, `ok` (the 200–299 range), `url`, the
/// `headers` property (a `Headers` instance — the D91 class surface
/// over the D90 ride), and the `text()` method over the hidden body
/// property (the lossy UTF-8 decode — encoding sniffing is recorded).
fn build_response_object(
    context: &mut Context,
    status: u16,
    url: &str,
    body: &[u8],
    headers: &[(String, String)],
) -> JsResult<JsObject> {
    let text = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(response_text_shim),
    )
    .name("text")
    .build();
    // The headers property (leg 83, D91): a `Headers` instance — built
    // before the initializer chain so the context borrows stay disjoint
    // (the D89/D90 discipline).
    let headers_value: JsValue = crate::headers::build_headers_instance(headers, context)?.into();
    let response_body = String::from_utf8_lossy(body).into_owned();
    let mut initializer = ObjectInitializer::new(context);
    initializer
        .property(
            JsString::from("status"),
            JsValue::from(status),
            Attribute::all(),
        )
        .property(
            JsString::from("ok"),
            JsValue::from((200..=299).contains(&status)),
            Attribute::all(),
        )
        .property(
            JsString::from("url"),
            JsValue::from(JsString::from(url)),
            Attribute::all(),
        )
        .property(JsString::from("headers"), headers_value, Attribute::all())
        .property(
            JsString::from(RESPONSE_BODY_PROPERTY),
            JsValue::from(JsString::from(response_body)),
            Attribute::all(),
        )
        .property(JsString::from("text"), text, Attribute::all());
    Ok(initializer.build())
}

/// Builds the realm `Error` object a network-error settle rejects with:
/// the realm's own `Error` constructor over the rendered message (the
/// rejection value is a real `instanceof Error`, the browser shape).
fn build_error_object(context: &mut Context, message: &str) -> JsResult<JsObject> {
    let constructor = context
        .global_object()
        .get(JsString::from("Error"), context)?
        .as_callable()
        .ok_or_else(|| type_error("the Error constructor is missing from the realm"))?;
    constructor.construct(&[JsValue::from(JsString::from(message))], None, context)
}

/// The hidden fetch store off the realm's global object. Fail-closed: a
/// missing or non-object store is a native `TypeError` (the realm was
/// built by [`install`] — anything else is tampering or corruption, the
/// D56 class). Crate-visible: the XHR `send` (D76) enqueues into the
/// same store.
pub(crate) fn fetch_store(context: &mut Context) -> JsResult<JsObject> {
    let value = context
        .global_object()
        .get(JsString::from(STORE_PROPERTY), context)?;
    value.as_object().ok_or_else(|| {
        JsError::from_native(
            boa_engine::JsNativeError::typ()
                .with_message("the fetch store is missing from the realm"),
        )
    })
}

/// The store's `entries` table. Fail-closed like [`fetch_store`].
pub(crate) fn fetch_entries(store: &JsObject, context: &mut Context) -> JsResult<JsObject> {
    let value = store.get(JsString::from("entries"), context)?;
    value.as_object().ok_or_else(|| {
        JsError::from_native(
            boa_engine::JsNativeError::typ().with_message("the fetch entries table is malformed"),
        )
    })
}

/// The store's `nextId` counter as a [`u32`] (the id space — `PropertyKey`'s
/// numeric keys cap at `NonMaxU32`). Fail-closed on a malformed counter.
pub(crate) fn read_next_id(store: &JsObject, context: &mut Context) -> JsResult<u32> {
    let value = store
        .get(JsString::from("nextId"), context)?
        .to_number(context)?;
    if !value.is_finite() || value < 0.0 {
        return Err(JsError::from_native(
            boa_engine::JsNativeError::typ().with_message("the fetch id counter is malformed"),
        ));
    }
    u32::try_from(value as u64).map_err(|_| {
        JsError::from_native(
            boa_engine::JsNativeError::typ().with_message("the fetch id space is exhausted"),
        )
    })
}

/// One entry field as an owned string. `None` for a missing or non-string
/// value — the scan skips the entry (the D56 posture); the settle path
/// never reads fields (the entry shape is host-written).
fn string_field(object: &JsObject, name: &str, context: &mut Context) -> JsResult<Option<String>> {
    let value = object.get(JsString::from(name), context)?;
    if !value.is_string() {
        return Ok(None);
    }
    Ok(Some(
        value
            .as_string()
            .map(|text| text.to_std_string_lossy())
            .unwrap_or_default(),
    ))
}
#[cfg(test)]
mod tests {
    use crate::engine::{JsEngine, ScriptError, ScriptValue};
    use crate::fetch::{FetchOutcome, PendingFetch, STORE_PROPERTY};

    /// The queued pending fetches as `(url, method, body)` triples — the
    /// test shape reads the seam's typed data, not the realm store.
    fn pending_triples(engine: &mut JsEngine) -> Vec<(String, String, Vec<u8>)> {
        engine
            .pending_fetches()
            .expect("the scan resolves")
            .into_iter()
            .map(|fetch: PendingFetch| (fetch.url, fetch.method, fetch.body))
            .collect()
    }

    /// Settles the single queued fetch with a `200` response over `body`.
    fn settle_ok(engine: &mut JsEngine, body: &[u8]) {
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(pending.len(), 1, "exactly one fetch is queued");
        engine
            .settle_fetch(
                pending[0].id,
                FetchOutcome::Response {
                    status: 200,
                    url: "http://example.com/api".to_owned(),
                    body: body.to_vec(),
                    headers: Vec::new(),
                },
            )
            .expect("the settle resolves");
    }

    #[test]
    fn should_expose_response_headers_on_the_response_object() {
        // The D90 ride upgraded at D91: the settle's response headers
        // ride the response object as a `headers` Headers instance —
        // the case-insensitive get and the ordered forEach see them.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/api').then(function (r) { \
                 window.__ct = r.headers.get('content-type'); \
                 var out = []; \
                 r.headers.forEach(function (value, name) { \
                     out.push(name + '=' + value); }); \
                 window.__list = out.join(','); });",
            )
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        engine
            .settle_fetch(
                pending[0].id,
                FetchOutcome::Response {
                    status: 200,
                    url: "http://example.com/api".to_owned(),
                    body: b"hi".to_vec(),
                    headers: vec![
                        ("Content-Type".to_owned(), "text/plain".to_owned()),
                        ("X-Server".to_owned(), "nav".to_owned()),
                    ],
                },
            )
            .expect("the settle resolves");
        engine.run_jobs().expect("the jobs flush");
        assert_eq!(
            engine.evaluate("window.__ct").expect("valid source"),
            ScriptValue::String("text/plain".to_owned()),
            "the lookup is ASCII case-insensitive (the D90 rule)"
        );
        assert_eq!(
            engine.evaluate("window.__list").expect("valid source"),
            ScriptValue::String("Content-Type=text/plain,X-Server=nav".to_owned()),
            "the headers ride in settle order"
        );
    }

    #[test]
    fn should_expose_empty_response_headers_when_the_settle_carries_none() {
        // A settle without headers rides an empty Headers instance —
        // the property is always present (the browser's shape).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/api').then(function (r) { \
                 window.__count = 0; \
                 r.headers.forEach(function () { window.__count += 1; }); \
                 window.__get = r.headers.get('x'); });",
            )
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        engine
            .settle_fetch(
                pending[0].id,
                FetchOutcome::Response {
                    status: 200,
                    url: "http://example.com/api".to_owned(),
                    body: b"hi".to_vec(),
                    headers: Vec::new(),
                },
            )
            .expect("the settle resolves");
        engine.run_jobs().expect("the jobs flush");
        assert_eq!(
            engine.evaluate("window.__count").expect("valid source"),
            ScriptValue::Number(0.0),
            "the empty shape rides as an empty Headers instance"
        );
        assert_eq!(
            engine.evaluate("window.__get").expect("valid source"),
            ScriptValue::Null,
            "a missing name reads null"
        );
    }

    #[test]
    fn should_return_a_promise_when_fetch_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var p = fetch('http://example.com/api'); \
                 window.__thenable = typeof p.then === 'function';",
            )
            .expect("valid source");
        assert_eq!(
            engine.evaluate("window.__thenable").expect("valid source"),
            ScriptValue::Boolean(true),
            "the fetch result is a promise (a thenable function)"
        );
    }

    #[test]
    fn should_queue_a_typed_pending_fetch_when_fetch_is_called() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/api'); \
                 fetch('HTTPS://Example.COM/other');",
            )
            .expect("valid source");
        assert_eq!(
            pending_triples(&mut engine),
            vec![
                (
                    "http://example.com/api".to_owned(),
                    "GET".to_owned(),
                    Vec::new()
                ),
                (
                    // The scheme gate is ASCII case-insensitive; the URL
                    // string rides verbatim (the app parses it).
                    "HTTPS://Example.COM/other".to_owned(),
                    "GET".to_owned(),
                    Vec::new()
                ),
            ],
            "the queue reports typed requests in registration order (GET default)"
        );
    }

    #[test]
    fn should_read_method_and_body_from_the_init_when_given() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/search', { method: 'POST', body: 'q=1' }); \
                 fetch('http://example.com/propfind', { method: 'PROPFIND' });",
            )
            .expect("valid source");
        assert_eq!(
            pending_triples(&mut engine),
            vec![
                (
                    "http://example.com/search".to_owned(),
                    "POST".to_owned(),
                    b"q=1".to_vec()
                ),
                (
                    // An unlisted token rides verbatim (the net stack's
                    // open method escape).
                    "http://example.com/propfind".to_owned(),
                    "PROPFIND".to_owned(),
                    Vec::new()
                ),
            ],
            "the init dict shapes the request"
        );
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_the_url_is_not_a_string() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .evaluate("fetch(42);")
            .expect_err("a non-string URL fails closed");
        assert!(
            matches!(error, ScriptError::Runtime(_)),
            "expected a runtime error, got {error:?}"
        );
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_the_url_is_not_http() {
        // The v0 gate: absolute http(s) URLs only (the app parses the
        // rest); relative URLs and other schemes are TypeError shapes.
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "fetch('ftp://example.com/');",
            "fetch('/relative/path');",
            "fetch('');",
        ] {
            let error = engine
                .evaluate(source)
                .expect_err("the non-http URL fails closed");
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
        assert!(
            engine
                .pending_fetches()
                .expect("the scan resolves")
                .is_empty(),
            "the gated calls queue nothing"
        );
    }

    #[test]
    fn should_fail_closed_with_a_runtime_error_when_the_init_is_malformed() {
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "fetch('http://example.com/', 42);",
            "fetch('http://example.com/', { body: 42 });",
            // The method token gate: a token with whitespace/CRLF never
            // rides the wire (the request-injection class).
            "fetch('http://example.com/', { method: 'GET\\r\\nX: 1' });",
        ] {
            let error = engine
                .evaluate(source)
                .expect_err("the malformed init fails closed");
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
    }

    #[test]
    fn should_settle_a_pending_fetch_with_a_response_when_settled() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/api').then(function (response) { \
                 window.__status = response.status; \
                 window.__ok = response.ok; \
                 window.__url = response.url; \
                 return response.text(); \
                 }).then(function (text) { window.__text = text; });",
            )
            .expect("valid source");
        settle_ok(&mut engine, b"hi");
        engine.run_jobs().expect("the jobs flush");
        assert_eq!(
            engine.evaluate("window.__status").expect("valid source"),
            ScriptValue::Number(200.0)
        );
        assert_eq!(
            engine.evaluate("window.__ok").expect("valid source"),
            ScriptValue::Boolean(true),
            "200 is a success status"
        );
        assert_eq!(
            engine.evaluate("window.__url").expect("valid source"),
            ScriptValue::String("http://example.com/api".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__text").expect("valid source"),
            ScriptValue::String("hi".to_owned()),
            "text() resolves with the response body"
        );
    }

    #[test]
    fn should_report_ok_by_status_range_when_settled() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/a').then(function (r) { window.__a = r.ok; }); \
                 fetch('http://example.com/b').then(function (r) { window.__b = r.ok; });",
            )
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(pending.len(), 2);
        // 299 is the top of the success range; 404 is not.
        engine
            .settle_fetch(
                pending[0].id,
                FetchOutcome::Response {
                    status: 299,
                    url: "http://example.com/a".to_owned(),
                    body: Vec::new(),
                    headers: Vec::new(),
                },
            )
            .expect("the settle resolves");
        engine.run_jobs().expect("the jobs flush");
        engine
            .settle_fetch(
                pending[1].id,
                FetchOutcome::Response {
                    status: 404,
                    url: "http://example.com/b".to_owned(),
                    body: Vec::new(),
                    headers: Vec::new(),
                },
            )
            .expect("the settle resolves");
        engine.run_jobs().expect("the jobs flush");
        assert_eq!(
            engine.evaluate("window.__a").expect("valid source"),
            ScriptValue::Boolean(true)
        );
        assert_eq!(
            engine.evaluate("window.__b").expect("valid source"),
            ScriptValue::Boolean(false),
            "404 is not a success status"
        );
    }

    #[test]
    fn should_reject_a_pending_fetch_with_a_network_error_when_settled() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/api').then(function () { window.__resolved = 1; }, \
                 function (error) { \
                     window.__message = error.message; \
                     window.__is_error = error instanceof Error; \
                 });",
            )
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        engine
            .settle_fetch(
                pending[0].id,
                FetchOutcome::NetworkError {
                    message: "connection refused".to_owned(),
                },
            )
            .expect("the settle resolves");
        engine.run_jobs().expect("the jobs flush");
        assert_eq!(
            engine.evaluate("window.__resolved").expect("valid source"),
            ScriptValue::Undefined,
            "the rejection path ran, not the resolution"
        );
        assert_eq!(
            engine.evaluate("window.__message").expect("valid source"),
            ScriptValue::String("connection refused".to_owned())
        );
        assert_eq!(
            engine.evaluate("window.__is_error").expect("valid source"),
            ScriptValue::Boolean(true),
            "the rejection value is a realm Error"
        );
    }

    #[test]
    fn should_consume_the_entry_when_settle_fetch_runs() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("fetch('http://example.com/api');")
            .expect("valid source");
        let pending = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(pending.len(), 1);
        let id = pending[0].id;
        settle_ok(&mut engine, b"");
        assert!(
            engine
                .pending_fetches()
                .expect("the scan resolves")
                .is_empty(),
            "the settled entry is consumed"
        );
        let error = engine
            .settle_fetch(
                id,
                FetchOutcome::Response {
                    status: 200,
                    url: "http://example.com/api".to_owned(),
                    body: Vec::new(),
                    headers: Vec::new(),
                },
            )
            .expect_err("a consumed id fails closed");
        assert!(
            matches!(error, ScriptError::Engine(_)),
            "expected an engine error, got {error:?}"
        );
    }

    #[test]
    fn should_snapshot_without_consuming_when_pending_fetches_is_read() {
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate("fetch('http://example.com/a'); fetch('http://example.com/b');")
            .expect("valid source");
        let first = engine.pending_fetches().expect("the scan resolves");
        let second = engine.pending_fetches().expect("the scan resolves");
        assert_eq!(first.len(), 2);
        assert_eq!(second.len(), 2, "the read is a snapshot, not a take");
        assert_eq!(first[0].id, second[0].id, "the ids are stable across reads");
        engine
            .settle_fetch(
                first[0].id,
                FetchOutcome::Response {
                    status: 200,
                    url: "http://example.com/a".to_owned(),
                    body: Vec::new(),
                    headers: Vec::new(),
                },
            )
            .expect("the settle resolves");
        assert_eq!(
            engine.pending_fetches().expect("the scan resolves").len(),
            1,
            "only the settled entry is consumed"
        );
    }

    #[test]
    fn should_fail_closed_when_settling_an_unknown_id() {
        let mut engine = JsEngine::new().expect("the engine builds");
        let error = engine
            .settle_fetch(
                99,
                FetchOutcome::Response {
                    status: 200,
                    url: "http://example.com/".to_owned(),
                    body: Vec::new(),
                    headers: Vec::new(),
                },
            )
            .expect_err("an unknown id fails closed");
        assert!(
            matches!(error, ScriptError::Engine(_)),
            "expected an engine error, got {error:?}"
        );
    }

    #[test]
    fn should_decode_the_body_lossily_when_the_response_body_is_not_utf8() {
        // The seam's v0 posture: the body decodes lossily to UTF-8 (the
        // engine-seam string mapping — encoding sniffing is recorded).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/api').then(function (r) { \
                 return r.text(); \
                 }).then(function (t) { window.__text = t; });",
            )
            .expect("valid source");
        settle_ok(&mut engine, &[b'h', 0xFF, b'i']);
        engine.run_jobs().expect("the jobs flush");
        assert_eq!(
            engine.evaluate("window.__text").expect("valid source"),
            ScriptValue::String("h\u{FFFD}i".to_owned()),
            "the invalid byte replaces with U+FFFD"
        );
    }

    // --- Request headers (leg 81, D89) ---------------------------------------

    /// The pending fetches as `(url, headers)` pairs — the test shape for
    /// the header seam (the `pending_triples` sibling).
    fn pending_headers(engine: &mut JsEngine) -> Vec<(String, Vec<(String, String)>)> {
        engine
            .pending_fetches()
            .expect("the scan resolves")
            .into_iter()
            .map(|fetch: PendingFetch| (fetch.url, fetch.headers))
            .collect()
    }

    #[test]
    fn should_carry_headers_from_the_init_record_shape() {
        // The record shape (the common web's `headers: {...}` form): the
        // pairs ride in key order.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/api', { headers: { \
                 'Content-Type': 'application/json', 'X-Token': 'abc' } });",
            )
            .expect("valid source");
        assert_eq!(
            pending_headers(&mut engine),
            vec![(
                "http://example.com/api".to_owned(),
                vec![
                    ("Content-Type".to_owned(), "application/json".to_owned()),
                    ("X-Token".to_owned(), "abc".to_owned()),
                ]
            )],
            "the record shape carries the pairs in key order"
        );
    }

    #[test]
    fn should_carry_headers_from_the_init_array_of_pairs_shape() {
        // The sequence shape: an array of two-string pairs rides in list
        // order (the WHATWG HeadersInit's second form).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/api', { headers: [ \
                 ['A', '1'], ['B', '2'] ] });",
            )
            .expect("valid source");
        assert_eq!(
            pending_headers(&mut engine),
            vec![(
                "http://example.com/api".to_owned(),
                vec![
                    ("A".to_owned(), "1".to_owned()),
                    ("B".to_owned(), "2".to_owned()),
                ]
            )],
            "the array shape carries the pairs in list order"
        );
    }

    #[test]
    fn should_carry_no_headers_when_the_init_omits_them() {
        // The empty shape: a plain fetch and an init without headers both
        // carry the empty header list.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/a'); \
                 fetch('http://example.com/b', { method: 'POST' }); \
                 fetch('http://example.com/c', { headers: null });",
            )
            .expect("valid source");
        let pairs = pending_headers(&mut engine);
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[0].1, Vec::new(), "a plain fetch carries no headers");
        assert_eq!(
            pairs[1].1,
            Vec::new(),
            "an init without a headers field carries none"
        );
        assert_eq!(
            pairs[2].1,
            Vec::new(),
            "a null headers field carries none (the browser shape)"
        );
    }

    #[test]
    fn should_carry_headers_from_a_headers_instance_init() {
        // The D91 closure of the D89 recorded refinement: the init's
        // `headers` accepts a Headers instance — its list rides the
        // queue, re-gated at the boundary.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "var h = new Headers({ 'X-Token': 'abc' }); \
                 fetch('http://example.com/api', { headers: h });",
            )
            .expect("valid source");
        assert_eq!(
            pending_headers(&mut engine),
            vec![(
                "http://example.com/api".to_owned(),
                vec![("X-Token".to_owned(), "abc".to_owned())]
            )],
            "the Headers instance's pairs ride the queue"
        );
    }

    #[test]
    fn should_carry_headers_from_an_iterable_init_shape() {
        // The D126 close (the D125 recorded iterable-init candidate):
        // the init's `headers` rides a `Map`/iterator init as pairs —
        // the probe-measured F1/F3 shapes (the browser sends them on
        // the wire; the realm's record path read them empty).
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(
                "fetch('http://example.com/api', { headers: new Map([['X-Map', '1']]) }); \
                 fetch('http://example.com/api', { headers: (function* () { yield ['X-Gen', '2']; })() });",
            )
            .expect("valid source");
        assert_eq!(
            pending_headers(&mut engine),
            vec![
                (
                    "http://example.com/api".to_owned(),
                    vec![("X-Map".to_owned(), "1".to_owned())]
                ),
                (
                    "http://example.com/api".to_owned(),
                    vec![("X-Gen".to_owned(), "2".to_owned())]
                ),
            ],
            "the iterable init's pairs ride the queue (the D126 shape)"
        );
    }

    #[test]
    fn should_fail_closed_on_malformed_init_headers() {
        // The gate class (the D56/D75 fail-closed posture): a non-object,
        // a non-string member, a name outside the token class, and a value
        // carrying control characters (the CR/LF injection class) all fail
        // closed — nothing reaches the queue.
        let mut engine = JsEngine::new().expect("the engine builds");
        for source in [
            "fetch('http://example.com/', { headers: 42 });",
            "fetch('http://example.com/', { headers: 'X' });",
            "fetch('http://example.com/', { headers: { 'A': 42 } });",
            "fetch('http://example.com/', { headers: { 'A B': '1' } });",
            // The escape sequences keep the JS source on one line; the
            // parsed value carries the CR/LF the gate rejects.
            "fetch('http://example.com/', { headers: { 'A\\r\\nB': '1' } });",
            "fetch('http://example.com/', { headers: { 'A': '1\\r\\nB: 2' } });",
            "fetch('http://example.com/', { headers: [['A']] });",
            "fetch('http://example.com/', { headers: ['A'] });",
            "fetch('http://example.com/', { headers: [['A', '1', '2']] });",
            // The D125 settle: the array-of-records shape fails closed on
            // the fetch init too (the shared parser — the browser rejects
            // the shape with a TypeError as well).
            "fetch('http://example.com/', { headers: [{ name: 'A', value: '1' }] });",
            "fetch('http://example.com/', { headers: [['A', '1'], 42] });",
        ] {
            let error = engine
                .evaluate(source)
                .expect_err(&format!("{source} must fail closed"));
            assert!(
                matches!(error, ScriptError::Runtime(_)),
                "{source} expected a runtime error, got {error:?}"
            );
        }
        assert!(
            engine
                .pending_fetches()
                .expect("the scan resolves")
                .is_empty(),
            "the gated fetches queue nothing"
        );
    }

    #[test]
    fn should_skip_an_entry_whose_headers_field_is_tampered() {
        // The D56 tamper class: the entry's headers field is host-written;
        // a tampered value skips the entry rather than failing the drain.
        let mut engine = JsEngine::new().expect("the engine builds");
        engine
            .evaluate(&format!(
                "fetch('http://example.com/api'); \
                 {STORE_PROPERTY}.entries['1'].headers = 'malformed';"
            ))
            .expect("valid source");
        assert!(
            engine
                .pending_fetches()
                .expect("the scan resolves")
                .is_empty(),
            "the tampered entry is skipped"
        );
    }
}
