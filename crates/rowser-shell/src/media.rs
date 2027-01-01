//! The media resource loader v0 (leg 162 — the Phase 5 decoder/output
//! leg's host loading layer): the D169 source seam's consumer — the
//! document-base resolution + the http(s)/file fetch the resource shape
//! rides.
//!
//! The loader turns a parsed [`MediaSource`] into a [`MediaResource`]:
//!
//! - an inline `data:` resource rides its decoded bytes + mediatype
//!   verbatim (the D169 decode already happened at parse time);
//! - an absolute reference parses through the D65 URL model and fetches
//!   by scheme — `http:`/`https:` ride a raw GET over [`Client::fetch`]
//!   (the D66/D152 shape — cookies attach from the jar; the body rides
//!   as raw bytes, no UTF-8 gate), `file:` reads the filesystem path
//!   (the v0 URL model's `localhost` host shape; the path rides as
//!   stored — percent-decoding rides a recorded refinement, rowser-net
//!   carries no decoder);
//! - a relative reference resolves against the document base first
//!   (the D65 resolver) and then fetches like an absolute one.
//!
//! The status gate is the 2xx band; every other shape fails closed
//! (the D56/D57 posture). The mediatype seam (D174): the http(s) band
//! rides the response's `Content-Type` verbatim (absent → `None` — the
//! no-sniffing posture; the pipeline fails closed as `MissingMediaType`);
//! the `file:` band defaults the mediatype from the path's extension
//! (the D8/D9 media-floor table below — unknown extensions fail closed
//! `None`). The inline `data:` band keeps the D169 verbatim shape.
//!
//! Tests: the unit tests at the bottom are FS-free + network-free
//! (AGENTS.md) — the mock connector (the D66/D152 shape) serves canned
//! responses and records the resolved request URLs; the `file:` read
//! boundary rides the crate's integration test in `tests/media.rs`
//! (the D77/D142/D152 persistence-test precedent).

use std::fmt;
use std::path::{Path, PathBuf};

use rowser_media::source::MediaSource;
use rowser_net::{Client, Method, NetError, Request, Url};

/// Why a media resource could not be loaded (the fail-closed D56/D57
/// posture — a failed load never becomes a partial resource).
#[derive(Debug)]
pub enum MediaLoadError {
    /// The source was empty — there is no resource to load.
    EmptySource,
    /// A relative reference arrived without a document base to resolve
    /// against.
    MissingDocumentBase,
    /// The source (or its resolution) is not a parseable URL — or a
    /// `file:` URL carries a host other than the v0 `localhost` shape.
    InvalidUrl,
    /// The resolved URL's scheme is not a fetchable media scheme
    /// (v0: `http`, `https`, `file`).
    UnsupportedScheme(String),
    /// Reading the `file:` resource failed (bad path, permissions, IO).
    FileRead(std::io::Error),
    /// The resource needs a fetch client and the window carries none (the
    /// file/default-entry posture — the D76 client-less class: the
    /// `data:`/`file:` bands ride without one; the http(s) band fails
    /// closed).
    NoClient,
    /// The http(s) fetch failed (connector/transport error).
    Fetch(NetError),
    /// The http(s) fetch settled with a non-2xx status.
    UnexpectedStatus(u16),
}

impl fmt::Display for MediaLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySource => f.write_str("the media source is empty"),
            Self::MissingDocumentBase => {
                f.write_str("a relative media source needs a document base URL")
            }
            Self::InvalidUrl => f.write_str("the media source is not a valid URL"),
            Self::UnsupportedScheme(scheme) => {
                write!(f, "the media source scheme {scheme:?} is not fetchable")
            }
            Self::FileRead(err) => write!(f, "failed to read the media file: {err}"),
            Self::NoClient => write!(
                f,
                "the media resource needs a fetch client; none is bound to the window"
            ),
            Self::Fetch(err) => write!(f, "failed to fetch the media resource: {err}"),
            Self::UnexpectedStatus(status) => {
                write!(f, "the media fetch returned status {status}")
            }
        }
    }
}

impl std::error::Error for MediaLoadError {}

/// A loaded media resource — the bytes the decoder stack consumes, plus
/// the mediatype when the source carried one (the `data:` URL's inline
/// mediatype; the http(s) response's `Content-Type`; the `file:` path's
/// extension default — [`default_media_type_for_path`]; `None` on the
/// fail-closed shapes the pipeline gates as `MissingMediaType`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaResource {
    /// The resource bytes (the `data:` payload verbatim; the fetch body
    /// raw; the `file:` read verbatim).
    pub bytes: Vec<u8>,
    /// The mediatype the resource carries, when the source or its band
    /// provides one (the D174 seam).
    pub media_type: Option<String>,
}

/// The file-extension defaulting table (the D8/D9 media-floor formats —
/// the v0 set): the `file:` band has no protocol header to carry a
/// mediatype, so the path's extension defaults it. Unknown extensions
/// fail closed (`None` — the pipeline's `MissingMediaType` gate owns it);
/// the table extends as the decoder legs land their formats.
const MEDIA_FILE_TYPES: [(&str, &str); 7] = [
    ("wav", "audio/wav"),
    ("flac", "audio/flac"),
    ("mp3", "audio/mpeg"),
    ("ogg", "audio/ogg"),
    ("oga", "audio/ogg"),
    ("opus", "audio/ogg"),
    ("webm", "video/webm"),
];

/// Defaults the `file:` resource's mediatype from the path's extension
/// (the ASCII case-insensitive table lookup; a missing/non-UTF-8/
/// unknown extension fails closed as `None`).
fn default_media_type_for_path(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?;
    MEDIA_FILE_TYPES
        .iter()
        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(extension))
        .map(|(_, media_type)| *media_type)
}

/// Loads a media resource from a parsed [`MediaSource`]: the inline
/// `data:` shape rides its decoded bytes; absolute + relative references
/// resolve through the D65 URL model (relative against `base`) and fetch
/// by scheme — `http:`/`https:` over [`Client::fetch`] (a raw GET; the
/// 2xx band gates; the body rides raw; the `Content-Type` header rides
/// as the mediatype — absent fails closed `None`), `file:` reads the
/// filesystem path (the v0 `localhost` host shape; the path rides as
/// stored; the extension defaults the mediatype — unknown fails closed
/// `None`).
/// `now_ms` is the host-driven wall time the fetch rides (the D56/D66
/// posture). `client` is the fetch client — `None` for the windowless
/// posture (the file/default entries carry no navigation surface — the
/// D76 client-less class: the `data:`/`file:` bands ride; the http(s)
/// band fails closed as [`MediaLoadError::NoClient`]). Every failure
/// shape fails closed ([`MediaLoadError`]).
pub fn load_media_resource(
    source: &MediaSource,
    base: Option<&Url>,
    client: Option<&mut Client>,
    now_ms: u64,
) -> Result<MediaResource, MediaLoadError> {
    match source {
        MediaSource::Empty => Err(MediaLoadError::EmptySource),
        MediaSource::Data { bytes, media_type } => Ok(MediaResource {
            bytes: bytes.clone(),
            media_type: media_type.clone(),
        }),
        MediaSource::Absolute { url } => {
            let url = Url::parse(url).map_err(|_| MediaLoadError::InvalidUrl)?;
            fetch_resolved(&url, client, now_ms)
        }
        MediaSource::Relative { reference } => {
            let base = base.ok_or(MediaLoadError::MissingDocumentBase)?;
            let url = base
                .resolve(reference)
                .map_err(|_| MediaLoadError::InvalidUrl)?;
            fetch_resolved(&url, client, now_ms)
        }
    }
}

/// Fetches a resolved URL by scheme: the http(s) band rides the raw GET
/// over the client (the 2xx gate — `None` fails closed as
/// [`MediaLoadError::NoClient`]); `file:` reads the path (no client);
/// anything else fails closed as unsupported.
fn fetch_resolved(
    url: &Url,
    client: Option<&mut Client>,
    now_ms: u64,
) -> Result<MediaResource, MediaLoadError> {
    match url.scheme.as_str() {
        "http" | "https" => {
            let Some(client) = client else {
                return Err(MediaLoadError::NoClient);
            };
            let request = Request::new(Method::Get, url.clone());
            let response = client
                .fetch(&request, now_ms)
                .map_err(MediaLoadError::Fetch)?;
            if !(200..=299).contains(&response.status) {
                return Err(MediaLoadError::UnexpectedStatus(response.status));
            }
            // The mediatype seam (D174): the response's `Content-Type`
            // rides verbatim (the pipeline owns the token normalization —
            // the parameter strip rides dispatch); absent stays `None`
            // (the no-sniffing posture — the pipeline fails closed).
            let media_type = response.header("Content-Type").map(str::to_owned);
            Ok(MediaResource {
                bytes: response.body,
                media_type,
            })
        }
        "file" => {
            // The v0 URL model's file shape carries the `localhost`
            // host (the parser rejects empty hosts); a foreign host is
            // malformed for this loader.
            if url.host != "localhost" {
                return Err(MediaLoadError::InvalidUrl);
            }
            let path = PathBuf::from(url.path.as_str());
            // The mediatype defaulting (D174): the file: band has no
            // protocol header — the path's extension defaults the
            // mediatype (unknown extensions fail closed `None`).
            let media_type = default_media_type_for_path(&path).map(str::to_owned);
            let bytes = std::fs::read(&path).map_err(MediaLoadError::FileRead)?;
            Ok(MediaResource { bytes, media_type })
        }
        other => Err(MediaLoadError::UnsupportedScheme(other.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use rowser_media::element::{MediaElement, MediaKind, PlaybackState};
    use rowser_media::source::MediaSource;
    use rowser_media::wav::WavDecoder;
    use rowser_net::{Connector, CookieJar, NetError, Request, Url};

    /// A canned-response connector (the D66/D152 mock shape) keyed by the
    /// exact request URL; a URL absent from the map fails with a
    /// connector error (the fetch-failure test shape). Records every
    /// request it served (the resolution pins read the resolved URL).
    struct MockConnector {
        responses: BTreeMap<String, Vec<u8>>,
        calls: Mutex<Vec<Request>>,
    }

    impl MockConnector {
        fn new(responses: &[(&str, Vec<u8>)]) -> Arc<Self> {
            Arc::new(Self {
                responses: responses
                    .iter()
                    .map(|(url, body)| ((*url).to_string(), body.clone()))
                    .collect(),
                calls: Mutex::new(Vec::new()),
            })
        }
    }

    impl Connector for MockConnector {
        fn exchange(&self, request: &Request) -> Result<Vec<u8>, NetError> {
            self.calls.lock().expect("calls lock").push(request.clone());
            self.responses
                .get(&request.url.to_string())
                .cloned()
                .ok_or_else(|| {
                    NetError::Connector(format!("no canned response for {}", request.url))
                })
        }
    }

    /// Builds one raw HTTP response: the status line + headers + a
    /// `Content-Length` head + the body (the D66/D152 mock shape).
    fn response(status: u16, reason: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status} {reason}\r\n").into_bytes();
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        out.extend_from_slice(body);
        out
    }

    /// Builds one raw HTTP response carrying a `Content-Type` header
    /// (the mediatype-seam test shape — the header value rides verbatim).
    fn response_typed(status: u16, reason: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status} {reason}\r\n").into_bytes();
        out.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        out.extend_from_slice(body);
        out
    }

    fn client_for(connector: Arc<MockConnector>) -> Client {
        Client::new(connector, CookieJar::new())
    }

    fn load(
        source: &str,
        base: Option<&str>,
        responses: &[(&str, Vec<u8>)],
    ) -> Result<MediaResource, MediaLoadError> {
        let connector = MockConnector::new(responses);
        let mut client = client_for(connector);
        let base = base.map(|b| Url::parse(b).expect("base parses"));
        let source = MediaSource::parse(source).expect("source parses");
        load_media_resource(&source, base.as_ref(), Some(&mut client), 0)
    }

    /// Loads without a client (the file/default-entry posture — the D76
    /// client-less class: the `data:`/`file:` bands ride; the http(s) band
    /// fails closed).
    fn load_without_client(source: &str) -> Result<MediaResource, MediaLoadError> {
        let source = MediaSource::parse(source).expect("source parses");
        load_media_resource(&source, None, None, 0)
    }

    /// The tiny WAV fixture (the D168/D169 test shape — PCM, 1 channel,
    /// 8 kHz, 16-bit, one zero frame).
    fn tiny_wav_bytes() -> Vec<u8> {
        let mut body = b"WAVE".to_vec();
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&16u32.to_le_bytes());
        body.extend_from_slice(&[1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x80, 0x3E, 0, 0, 2, 0, 16, 0]);
        body.extend_from_slice(b"data");
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(&[0, 0]);

        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// Standard-alphabet base64 of the fixture (the D169 wiring-pin shape).
    fn base64_of(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
            let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
            let triple = (b0 << 16) | (b1 << 8) | b2;
            out.push(ALPHABET[(triple >> 18) as usize] as char);
            out.push(ALPHABET[((triple >> 12) & 63) as usize] as char);
            if chunk.len() > 1 {
                out.push(ALPHABET[((triple >> 6) & 63) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(ALPHABET[(triple & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    // --- the inline data path ------------------------------------------

    #[test]
    fn should_load_inline_data_resource_bytes_and_media_type() {
        let encoded = base64_of(b"abc");
        let resource =
            load(&format!("data:audio/wav;base64,{encoded}"), None, &[]).expect("data url loads");
        assert_eq!(resource.bytes, b"abc");
        assert_eq!(resource.media_type.as_deref(), Some("audio/wav"));
    }

    #[test]
    fn should_load_inline_data_resource_without_media_type() {
        let resource = load("data:;base64,AAAB", None, &[]).expect("data url loads");
        assert_eq!(resource.bytes, vec![0, 0, 1]);
        assert_eq!(resource.media_type, None);
    }

    #[test]
    fn should_fail_when_source_is_empty() {
        let error = load("", None, &[]).expect_err("empty source fails");
        assert!(matches!(error, MediaLoadError::EmptySource));
    }

    // --- the client-less shapes (the file/default-entry posture) -----------

    #[test]
    fn should_fail_http_source_without_a_client() {
        let error = load_without_client("http://example.test/tone.wav")
            .expect_err("http rides no client-less shape");
        assert!(
            matches!(error, MediaLoadError::NoClient),
            "expected NoClient, got {error:?}"
        );
    }

    #[test]
    fn should_load_inline_data_resource_without_a_client() {
        let encoded = base64_of(b"abc");
        let resource = load_without_client(&format!("data:audio/wav;base64,{encoded}")).expect(
            "the data url loads client-less — the file/default entries carry no navigation surface",
        );
        assert_eq!(resource.bytes, b"abc");
        assert_eq!(resource.media_type.as_deref(), Some("audio/wav"));
    }

    // --- the resolution gate --------------------------------------------

    #[test]
    fn should_fail_relative_source_without_document_base() {
        let error = load("tone.wav", None, &[]).expect_err("no base fails");
        assert!(matches!(error, MediaLoadError::MissingDocumentBase));
    }

    #[test]
    fn should_resolve_relative_source_against_document_base() {
        let resource = load(
            "../media/tone.wav",
            Some("http://example.test/pages/index.html"),
            &[(
                "http://example.test/media/tone.wav",
                response(200, "OK", b"TONE"),
            )],
        )
        .expect("relative source resolves");
        assert_eq!(resource.bytes, b"TONE");
        assert_eq!(
            resource.media_type, None,
            "fetched resources carry no inline mediatype"
        );
    }

    #[test]
    fn should_fail_unparsable_absolute_source() {
        let error = load("http://", None, &[]).expect_err("empty host fails");
        assert!(matches!(error, MediaLoadError::InvalidUrl));
    }

    #[test]
    fn should_fail_unsupported_scheme() {
        let error = load("ftp://example.test/tone.wav", None, &[])
            .expect_err("ftp is not a fetchable media scheme");
        assert!(
            matches!(error, MediaLoadError::UnsupportedScheme(_)),
            "expected UnsupportedScheme, got {error:?}"
        );
    }

    // --- the fetch paths --------------------------------------------------

    #[test]
    fn should_fetch_absolute_http_source() {
        let resource = load(
            "http://example.test/tone.wav",
            None,
            &[("http://example.test/tone.wav", response(200, "OK", b"TONE"))],
        )
        .expect("http source fetches");
        assert_eq!(resource.bytes, b"TONE");
    }

    #[test]
    fn should_fetch_absolute_https_source() {
        let resource = load(
            "https://example.test/tone.wav",
            None,
            &[(
                "https://example.test/tone.wav",
                response(200, "OK", b"SECURE"),
            )],
        )
        .expect("https source fetches");
        assert_eq!(resource.bytes, b"SECURE");
    }

    #[test]
    fn should_carry_the_response_content_type_as_the_media_type() {
        let resource = load(
            "http://example.test/tone.wav",
            None,
            &[(
                "http://example.test/tone.wav",
                response_typed(200, "OK", "audio/wav; codecs=1", b"TONE"),
            )],
        )
        .expect("http source fetches");
        assert_eq!(
            resource.media_type.as_deref(),
            Some("audio/wav; codecs=1"),
            "the Content-Type header rides verbatim (the pipeline owns the \
             token normalization — the parameter strip rides dispatch)"
        );
    }

    #[test]
    fn should_carry_no_media_type_when_the_response_omits_content_type() {
        let resource = load(
            "http://example.test/tone.wav",
            None,
            &[("http://example.test/tone.wav", response(200, "OK", b"TONE"))],
        )
        .expect("http source fetches");
        assert_eq!(
            resource.media_type, None,
            "an absent Content-Type stays None (the no-sniffing posture — \
             the pipeline fails closed as MissingMediaType)"
        );
    }

    #[test]
    fn should_open_a_fetched_wav_resource_through_the_content_type_seam() {
        // The http-band wiring pin (the data-url wiring pin's sibling —
        // the fetched resource's mediatype now reaches the dispatch).
        let resource = load(
            "http://example.test/tone.wav",
            None,
            &[(
                "http://example.test/tone.wav",
                response_typed(200, "OK", "audio/wav", &tiny_wav_bytes()),
            )],
        )
        .expect("http source fetches");
        let wav = WavDecoder::parse(&resource.bytes).expect("valid wav");
        let mut element = MediaElement::new(MediaKind::Audio);
        element.set_src("http://example.test/tone.wav");
        element.note_metadata(Some(wav.duration()));

        assert_eq!(element.duration(), Some(1.0 / 8_000.0));
    }

    #[test]
    fn should_ride_2xx_statuses_beyond_200() {
        let resource = load(
            "http://example.test/tone.wav",
            None,
            &[(
                "http://example.test/tone.wav",
                response(206, "Partial Content", b"RANGE"),
            )],
        )
        .expect("206 rides");
        assert_eq!(resource.bytes, b"RANGE");
    }

    #[test]
    fn should_fail_when_fetch_fails() {
        let error =
            load("http://example.test/tone.wav", None, &[]).expect_err("connector failure rides");
        assert!(matches!(error, MediaLoadError::Fetch(_)));
    }

    #[test]
    fn should_fail_on_non_2xx_status() {
        let error = load(
            "http://example.test/tone.wav",
            None,
            &[(
                "http://example.test/tone.wav",
                response(404, "Not Found", b""),
            )],
        )
        .expect_err("404 fails");
        assert!(matches!(error, MediaLoadError::UnexpectedStatus(404)));
    }

    #[test]
    fn should_fail_file_source_with_foreign_host() {
        let error = load("file://example.test/tone.wav", None, &[])
            .expect_err("only localhost file hosts ride v0");
        assert!(matches!(error, MediaLoadError::InvalidUrl));
    }

    // --- the wiring pin ----------------------------------------------------

    #[test]
    fn should_load_data_url_wav_through_decoder_into_element() {
        let encoded = base64_of(&tiny_wav_bytes());
        let source_text = format!("data:audio/wav;base64,{encoded}");
        let resource = load(&source_text, None, &[]).expect("data url loads");

        let wav = WavDecoder::parse(&resource.bytes).expect("valid wav");
        let mut element = MediaElement::new(MediaKind::Audio);
        element.set_src(&source_text);
        element.note_metadata(Some(wav.duration()));

        assert_eq!(wav.frame_count(), 1);
        assert_eq!(element.state(), PlaybackState::Paused);
        assert_eq!(element.duration(), Some(1.0 / 8_000.0));
    }
}
