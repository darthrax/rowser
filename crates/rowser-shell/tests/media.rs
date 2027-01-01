//! The media resource loader's `file:` read boundary (leg 162): the
//! unit tests stay FS-free (AGENTS.md), so the read path rides the
//! crate's integration test — the D77/D142/D152 persistence-test
//! precedent (a unique temp path per test run; Drop cleans up on unwind
//! too).

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use rowser_media::source::MediaSource;
use rowser_media::wav::WavDecoder;
use rowser_net::{Client, Connector, CookieJar, NetError, Request, Url};
use rowser_shell::{MediaLoadError, load_media_resource};

/// A unique temp file path per test run with the given extension (pid +
/// counter — no tempfile dependency; the D77/D152 persistence-test
/// precedent; the extension-defaulting pins ride the shape).
fn temp_file_ext(tag: &str, ext: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "rowser-shell-media-{tag}-{}-{}.{ext}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed),
    ))
}

/// A unique temp file path per test run (the `.bin` shape — the
/// unknown-extension posture's carrier).
fn temp_file(tag: &str) -> PathBuf {
    temp_file_ext(tag, "bin")
}

/// Removes the temp file when the test ends (Drop runs on unwind too).
struct TempFile(PathBuf);

impl TempFile {
    fn new(tag: &str) -> Self {
        Self(temp_file(tag))
    }

    fn with_ext(tag: &str, ext: &str) -> Self {
        Self(temp_file_ext(tag, ext))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn client() -> Client {
    // The file path never touches the connector — an empty client is the
    // shape (no canned responses exist to serve).
    Client::new(std::sync::Arc::new(NeverConnector), CookieJar::new())
}

/// A connector that never serves (the file path must never reach it).
struct NeverConnector;

impl Connector for NeverConnector {
    fn exchange(&self, _request: &Request) -> Result<Vec<u8>, NetError> {
        unreachable!("the file path must never reach the connector")
    }
}

#[test]
fn should_load_file_url_resource() {
    let file = TempFile::new("load");
    std::fs::write(&file.0, b"FILE-TONE").expect("temp file writes");

    let source = MediaSource::parse(&format!("file://localhost{}", file.0.to_string_lossy()))
        .expect("file source parses");
    let resource =
        load_media_resource(&source, None, Some(&mut client()), 0).expect("file url loads");

    assert_eq!(resource.bytes, b"FILE-TONE");
    assert_eq!(
        resource.media_type, None,
        "the unknown `.bin` extension defaults to no mediatype (the \
         fail-closed extension posture — the pipeline fails closed as \
         MissingMediaType)"
    );
}

/// The tiny WAV fixture (the D168/D169 test shape — PCM, 1 channel,
/// 8 kHz, 16-bit, one zero frame; the module-local builder shape — the
/// D168 precedent: the integration test rides its own fixture copy).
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

#[test]
fn should_default_the_file_media_type_from_the_extension() {
    // The D8/D9 media-floor formats — the v0 defaulting table: every
    // mapped extension defaults its mediatype (the file: band has no
    // protocol header to carry one).
    for (ext, media_type) in [
        ("wav", "audio/wav"),
        ("flac", "audio/flac"),
        ("mp3", "audio/mpeg"),
        ("ogg", "audio/ogg"),
        ("oga", "audio/ogg"),
        ("opus", "audio/ogg"),
        ("webm", "video/webm"),
    ] {
        let file = TempFile::with_ext("default", ext);
        std::fs::write(&file.0, b"X").expect("temp file writes");

        let source = MediaSource::parse(&format!("file://localhost{}", file.0.to_string_lossy()))
            .expect("file source parses");
        let resource =
            load_media_resource(&source, None, Some(&mut client()), 0).expect("file url loads");

        assert_eq!(
            resource.media_type.as_deref(),
            Some(media_type),
            ".{ext} must default to {media_type}"
        );
    }
}

#[test]
fn should_default_the_file_extension_case_insensitively() {
    let file = TempFile::with_ext("case", "WAV");
    std::fs::write(&file.0, b"X").expect("temp file writes");

    let source = MediaSource::parse(&format!("file://localhost{}", file.0.to_string_lossy()))
        .expect("file source parses");
    let resource =
        load_media_resource(&source, None, Some(&mut client()), 0).expect("file url loads");

    assert_eq!(
        resource.media_type.as_deref(),
        Some("audio/wav"),
        "the extension match is ASCII case-insensitive"
    );
}

#[test]
fn should_load_a_file_wav_through_the_decoder() {
    // The file-band wiring pin (the data-url wiring pin's sibling at the
    // file: boundary — the bench/video.html shape's resource leg): the
    // extension-defaulted mediatype carries the bytes onto the D168
    // decoder.
    let file = TempFile::with_ext("wiring", "wav");
    std::fs::write(&file.0, tiny_wav_bytes()).expect("temp file writes");

    let source = MediaSource::parse(&format!("file://localhost{}", file.0.to_string_lossy()))
        .expect("file source parses");
    let resource =
        load_media_resource(&source, None, Some(&mut client()), 0).expect("file url loads");

    assert_eq!(resource.media_type.as_deref(), Some("audio/wav"));
    let wav = WavDecoder::parse(&resource.bytes).expect("valid wav");
    assert_eq!(wav.frame_count(), 1);
    assert_eq!(wav.duration(), 1.0 / 8_000.0);
}

#[test]
fn should_fail_when_file_read_fails() {
    let missing = temp_file("missing");
    let source = MediaSource::parse(&format!("file://localhost{}", missing.to_string_lossy()))
        .expect("file source parses");
    let error = load_media_resource(&source, None, Some(&mut client()), 0)
        .expect_err("a missing file fails");
    assert!(matches!(error, MediaLoadError::FileRead(_)));
}

#[test]
fn should_resolve_relative_file_source_against_file_base() {
    let file = TempFile::new("relative");
    std::fs::write(&file.0, b"REL-TONE").expect("temp file writes");

    let base = Url::parse(&format!(
        "file://localhost{}/",
        file.0.parent().unwrap().to_string_lossy()
    ))
    .expect("base parses");
    let source = MediaSource::parse(&file.0.file_name().unwrap().to_string_lossy())
        .expect("relative source parses");
    let resource = load_media_resource(&source, Some(&base), Some(&mut client()), 0)
        .expect("relative file source loads");

    assert_eq!(resource.bytes, b"REL-TONE");
}
