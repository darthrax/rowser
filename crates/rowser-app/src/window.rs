//! Windowed mode: the winit event loop presenting a page — the embedded
//! default start page (leg 42, docs/decisions.md D50), the real content
//! of an HTML file given as a positional argument (leg 17, D36), the
//! document fetched from a `--url` URL (leg 61, D69), or the session's
//! newest recorded visit on a bare launch — the session restore
//! (leg 142, C9 — the default page presents when no session is recorded
//! or the restore fails) — through the wgpu
//! backend (D4, D26), with the D4 empty-window fallback when no usable
//! GPU exists.
//!
//! The window carries the chrome band (leg 148, D156): the top
//! [`crate::chrome::BAND_HEIGHT_PX`] rows are the window chrome — the
//! band's consumers ride the draw + hit + action pattern (the nav
//! controls D157, the omnibox D158, the suggestion panel D159, the
//! theme D161, the tab strip D162, the context menu D164) — and the
//! page viewport is the surface minus the band; a click inside the band
//! is chrome (no document action — the [`crate::hit::window_to_document`]
//! mapping returns `None` there). The headless paths (the screenshot and
//! real-content entries, the WPT runner) never ride the band — the
//! byte-compared gate references stay identical.
//!
//! Lifecycle (D26): [`GpuBackend::probe`] runs first and never touches the
//! window — its failure means "no usable GPU" and the window stays as the
//! plain empty window (the deterministic CPU path remains the screenshot
//! gate's reference). On success the window is moved into the renderer
//! (winit keeps the platform window alive while the surface lives), so the
//! renderer must stay alive for the whole run. A runtime swapchain failure
//! degrades once: the window stays, rendering stops, the run still exits
//! cleanly.
//!
//! Interaction (leg 18, D37; leg 21; leg 24; leg 25; leg 33; leg 34;
//! leg 40; leg 52, D60; leg 56, D64; leg 60, D68): keyboard (arrow/page/home/end, form
//! editing, Space, select option navigation, button activation), wheel, left-click, and window-resize events drive
//! the pure state machines — [`crate::scroll::ScrollState`] for scrolling,
//! [`crate::hit`] for hit-testing and focus, and [`crate::form::FormState`]
//! for form editing, checkbox/radio toggling, and select option
//! navigation. A real content page re-rasterizes its built display list on
//! scroll (translate + raster, no re-layout), rebuilds it on a focus,
//! caret, or toggle change (the ring, the caret glyph, and the control
//! boxes paint in document coordinates and translate with the list),
//! re-layouts it on a form edit, a select navigation, or a window resize
//! (leg 40, D48) — a caret-only move re-presents without re-layout
//! (leg 33). A left-click on a run with an element identity dispatches
//! `click` onto the hydrated realm element through the page's script
//! surface (leg 52, D60 — the windowed click→dispatch wiring; button
//! activation, D43). Enter/Space on a focused `<button>` dispatch the same
//! `click` (leg 56, D64 — keyboard button activation over the same identity
//! path). Enter on a focused link dispatches its `click` and navigates
//! (leg 62, D70 — the keyboard shape of the D68 link navigation over the
//! same identity path). A left-click on a link navigates (leg 60, D68): the shell's
//! navigation surface fetches the href resolved against the document's base
//! URL and the windowed state rebuilds over the fetched document (the v0
//! file/default-page entries have no URL — absolute links navigate, relative
//! hrefs fail closed until the page loads from a URL; the `--url` entry
//! loads pages from a URL, leg 61/D69). A left-click (or Enter) on an
//! anchor carrying the `download` attribute downloads instead of
//! navigating (leg 144 — the download transfer v0): the shell's download
//! manager writes the raw body under the safe filename in the profile
//! downloads directory and records the D142 row. A right-click opens (or
//! replaces) the context menu at the cursor (leg 156, D164 — features.md
//! C12's v0 shape): the item vocabulary rides the hit target's anchor
//! identity (the D163 background open + the D152 download declaration)
//! and the active tab's session stack (the D157 back/reload shapes);
//! every click/Escape/scroll/resize dismisses the menu (the D159
//! panel-intercept posture extends).
//!
//! Event loop (leg 66, D74 + leg 67, D75 + leg 71, D79): the windowed
//! app drives the realm's event loop. Each pass through
//! [`ApplicationHandler::about_to_wait`] runs a tick — advance the
//! realm's virtual clock (D56, host-driven) to the wall time since the
//! script surface was built ([`WindowApp::script_epoch`]), fire the due
//! timers, drain the queued fetch requests (the D75 drain bridges the
//! realm's async fetch queue to the navigation surface's synchronous
//! `Client::fetch`), drain the realm's queued `localStorage`/`sessionStorage`
//! writes (the D79 drain applies them to the profile store and the
//! per-run session map), and drain microtasks — report-and-continue (the
//! window survives a failing tick). The loop arms its next wake at the
//! earliest of the run's exit deadline, the next pending timer deadline
//! (`JsEngine::next_timer_deadline`), and an immediate wake while
//! residual fetches remain, so a page's timers and fetch chains progress
//! even while idle; with none pending it blocks on events. The page-load
//! script pass (D73) ends with its own microtask checkpoint and a
//! storage-drain pass; the outgoing realm's writes drain before a
//! navigation replaces it, and the exit flush drains the final realm
//! (D79).
//!
//! v0 semantics (leg 40, D48): a real content page is laid out and
//! rasterized at the surface size — a window resize re-lays it out at the
//! new width (viewport-width-dependent geometry follows the window) and
//! re-rasterizes at the new canvas, and the scroll offset re-clamps to
//! the re-laid-out content and the new viewport. A degenerate size (e.g.
//! minimized) keeps the last frame. The D24 placeholder page is no longer
//! presented windowed (D50 — the windowed entry always presents real
//! content); it remains the `--screenshot` reference, and the `None`-page
//! machinery below stays as the recorded placeholder state. Clicks map
//! the last [`WindowEvent::CursorMoved`] position through the
//! surface-to-canvas stretch and the scroll offset onto document
//! coordinates before hit-testing ([`crate::hit::window_to_document`]);
//! the scale factor is ignored (the surface is sized in physical pixels).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::error::{EventLoopError, OsError};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowAttributes, WindowId};

use rowser_layout::TextContext;
use rowser_net::{
    CookieJar, CspPolicy, LiveWebSocket, Method, Request, RequestSite, SocketConnector, Url,
    WsEvent, WsMessage, bundled_roots, cors_response_check, csp_connect_check, is_mixed_content,
    is_simple_request, parse_set_cookie,
};
use rowser_render::{Framebuffer, GpuBackend, GpuError, GpuRenderer};
use rowser_script::{
    FetchOutcome, JsEngine, MediaDisplayState, PendingFetch, RealmSnapshot, ScriptError,
    ScriptSlot, ScriptValue, StorageWriteKind, StorageWriteOp, WsOpenRequest, WsSend,
    WsSendRequest, collect_script_slots,
};
use rowser_shell::{NavError, Navigation, NavigationResult, initiate_download, retry_download};
use rowser_storage::{DownloadState, Storage, StorageError};
use rowser_ui::bookmarks::{
    CLEAR_FORM_ACTION as BOOKMARK_CLEAR_FORM_ACTION,
    DELETE_FORM_ACTION as BOOKMARK_DELETE_FORM_ACTION,
    EDIT_FORM_ACTION as BOOKMARK_EDIT_FORM_ACTION, EDIT_TITLE_FIELD as BOOKMARK_EDIT_TITLE_FIELD,
    EDIT_URL_FIELD as BOOKMARK_EDIT_URL_FIELD, SEARCH_FORM_ACTION as BOOKMARK_SEARCH_FORM_ACTION,
    SEARCH_QUERY_FIELD as BOOKMARK_SEARCH_QUERY_FIELD,
};
use rowser_ui::downloads::{
    CLEAR_FORM_ACTION as DOWNLOAD_CLEAR_FORM_ACTION,
    DELETE_FORM_ACTION as DOWNLOAD_DELETE_FORM_ACTION,
    RETRY_FORM_ACTION as DOWNLOAD_RETRY_FORM_ACTION,
    SEARCH_FORM_ACTION as DOWNLOAD_SEARCH_FORM_ACTION,
    SEARCH_QUERY_FIELD as DOWNLOAD_SEARCH_QUERY_FIELD,
};
use rowser_ui::history::{CLEAR_FORM_ACTION, SEARCH_FORM_ACTION, SEARCH_QUERY_FIELD};
use rowser_ui::settings::{SET_FORM_ACTION, SET_VALUE_FIELD, SettingEntry};

use crate::chrome;
use crate::content::{self, ContentError, Page};
use crate::control;
use crate::control_http;
use crate::control_stdio;
use crate::crash::contain_tab_work;
use crate::default_page;
use crate::form::{FormKey, FormState, ToggleKind};
use crate::hit::{self, FocusState, RunPath};
use crate::media;
use crate::sample::{SAMPLE_FONT, SAMPLE_HEIGHT, SAMPLE_WIDTH};
use crate::scroll::{ScrollInput, ScrollState};
use crate::submit;
use crate::tabs::{self, Tab};
use crate::webdriver;
use crate::wpt::{WptRunOutcome, WptVerdict, classify_wpt_summary};

/// Title of the window.
const WINDOW_TITLE: &str = "rowser";

/// Why the windowed mode failed to start or run.
#[derive(Debug)]
pub(crate) enum WindowError {
    /// The platform event loop could not be created (e.g. no display server).
    EventLoop(EventLoopError),
    /// The OS refused to create the window.
    Window(OsError),
    /// Reading the window's HTML file failed (bad path, permissions, IO,
    /// non-UTF-8). Resolved before the event loop starts, so it is fatal
    /// without consuming the window (D36).
    Read(std::io::Error),
    /// The content pipeline failed over the window's HTML file (D36).
    Content(ContentError),
    /// The page's script surface failed to build or hydrate (D60).
    /// Resolved before the event loop starts, so it is fatal without
    /// consuming the window (the D36 discipline).
    Script(ScriptError),
    /// Fetching the URL entry's document failed (leg 61, D69): the net
    /// stack or the UTF-8 decode (the D68 taxonomy rides through).
    /// Resolved before the event loop starts, so it is fatal without
    /// consuming the window (the D36 discipline).
    Navigation(NavError),
    /// wgpu rendering failed after the window had been consumed by the
    /// renderer (fatal; nothing is left to show).
    Gpu(GpuError),
    /// The per-run WPT storage store could not open (leg 128): the
    /// in-memory store's failure fails the run fail-closed (the D36
    /// discipline — a WPT test never starts with degraded storage; the
    /// profile file never rides a WPT run, so a degraded fallback has
    /// nowhere honest to go).
    Storage(StorageError),
    /// Binding the control surface failed (leg 167 — the D49 control
    /// plane): the localhost listener could not bind (the port in use,
    /// or the address unavailable). Resolved before the event loop
    /// starts, so it is fatal without consuming the window (the D36
    /// discipline).
    Control(std::io::Error),
    /// Binding the WebDriver endpoint failed (leg 168 — the D49 control
    /// plane's second surface): the localhost HTTP listener could not
    /// bind. Resolved before the event loop starts, so it is fatal
    /// without consuming the window (the D36 discipline).
    WebDriver(std::io::Error),
}

impl fmt::Display for WindowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EventLoop(err) => write!(f, "failed to create the event loop: {err}"),
            Self::Window(err) => write!(f, "failed to create the window: {err}"),
            Self::Read(err) => write!(f, "failed to read the HTML file: {err}"),
            Self::Content(err) => write!(f, "{err}"),
            Self::Script(err) => {
                write!(f, "failed to build the page's script surface: {err}")
            }
            Self::Navigation(err) => write!(f, "failed to fetch the document: {err}"),
            Self::Gpu(err) => write!(f, "windowed rendering failed: {err}"),
            Self::Storage(err) => write!(f, "failed to open the WPT run's storage: {err}"),
            Self::Control(err) => write!(f, "failed to bind the control surface: {err}"),
            Self::WebDriver(err) => write!(f, "failed to bind the WebDriver endpoint: {err}"),
        }
    }
}

impl std::error::Error for WindowError {}

/// Application state for the windowed run.
/// One live WebSocket session (leg 92, D100): the D99 transport session
/// together with the realm instance's store id it serves. The sessions
/// die with the realm (the realm restarts per navigation — the D94
/// posture).
struct WsSession {
    id: u32,
    socket: LiveWebSocket,
}

/// The WebSocket pump interval (leg 92, D100): while live sessions
/// exist, the tick re-arms at this interval — the v0 shape has no socket
/// readiness notification (the D99 transport is caller-driven), so the
/// loop polls the sessions at a fixed cadence (the D74 host-driven clock
/// shape; the recorded refinement).
const WS_PUMP_INTERVAL: Duration = Duration::from_millis(50);

/// The media playback-cadence repaint interval (leg 170 — the D178
/// leg): a playing element re-arms the loop at this interval so the
/// controls' bar advances between repaints (the fixed cadence — the
/// frame-paced/vsync shape rides a recorded refinement; the D100/D175
/// pump-interval sibling).
const MEDIA_REPAINT_INTERVAL: Duration = Duration::from_millis(100);

pub(crate) struct WindowApp {
    /// Instant at which the loop exits itself; `None` runs until the window
    /// closes.
    deadline: Option<Instant>,
    /// First fatal error, reported to the caller after the loop exits.
    failure: Option<WindowError>,
    /// Platform window, kept alive only in fallback mode. In GPU mode the
    /// renderer owns it (via the surface's handle target), so this stays
    /// `None` and the window is identified by [`Self::window_id`].
    window: Option<Window>,
    /// Id of the window this app owns, for event routing.
    window_id: Option<WindowId>,
    /// The wgpu renderer, `Some` when the GPU path is active. Dropped only
    /// when the run ends (dropping it would close the window).
    renderer: Option<GpuRenderer>,
    /// Set after a runtime swapchain failure: stop rendering, keep the
    /// window (D26 degrade-once policy).
    degraded: bool,
    /// The built page to present: the real content's display list (scroll
    /// re-rasterizes it, D37). `None` is the recorded placeholder state
    /// (D24) — the windowed entry no longer constructs it (D50), but the
    /// machinery stays: the placeholder fits the canvas and never scrolls.
    /// Crate-visible for the control plane's DOM capture seam (leg 172 —
    /// D180 — the D179 `storage` promotion precedent).
    pub(crate) page: Option<Page>,
    /// The page's script surface (D60): the engine hydrates the presented
    /// page's document, and the windowed click→dispatch wiring resolves a
    /// hit run's element identity onto a hydrated realm element through it.
    /// `None` mirrors the placeholder's page-less state — the windowed
    /// entry always builds one (D50).
    pub(crate) script: Option<JsEngine>,
    /// The realm's wall-clock origin (leg 66, D74): the instant the
    /// presented page's script surface was built — the realm's virtual
    /// clock (D56, host-driven) counts milliseconds from here, and the
    /// windowed tick advances it against this origin. Reset whenever a
    /// fresh surface replaces the current one (the realm restarts —
    /// the D59 page-load semantics).
    script_epoch: Instant,
    /// The baseline realm signature (leg 75, D83): the canonical signature
    /// of the realm state the presented layout represents — captured
    /// between hydration and the page-load script pass at both surface
    /// build sites. The tick's sync step compares the realm's current
    /// signature against it; a mismatch re-lays-out the page from the
    /// realm snapshot (and the baseline advances to the snapshot's).
    /// `None` without a script surface (the placeholder state).
    realm_signature: Option<String>,
    /// The navigation surface (leg 60, D68): the shell's navigation core
    /// over the net stack — clicked links navigate through it. `None`
    /// mirrors the recorded v0 state: the windowed entry presents
    /// file/default pages with no URL to navigate from; production
    /// injection rides the URL-entry leg together with the trust-anchors
    /// decision (D67's recorded roots-source question).
    pub(crate) navigation: Option<Navigation>,
    /// The presented document's base URL (leg 60, D68): the base clicked
    /// link hrefs resolve against; `None` until the page loads from a URL
    /// (the v0 file/default-page entries have none — a relative href
    /// fail-closes without one).
    pub(crate) base_url: Option<Url>,
    /// Whether the window presents the internal history listing page (leg
    /// 131, D138 — features.md C4's listing half): the page builds from
    /// the D136 visit store and the form submissions intercept — the
    /// search/clear forms re-render the listing instead of navigating
    /// (the page is internal: no fetch target). `false` for every
    /// document-source page; a navigation resets it (the listing never
    /// outlives the page that built from it).
    history_page: bool,
    /// Whether the window presents the internal bookmark listing page
    /// (leg 133, D140 — features.md C5's listing half): the page builds
    /// from the D139 bookmark store and the form submissions intercept —
    /// the search, the per-row delete, and the clear-all forms
    /// re-render the listing instead of navigating (the page is
    /// internal: no fetch target). `false` for every document-source
    /// page; a navigation resets it (the listing never outlives the
    /// page that built from it).
    bookmarks_page: bool,
    /// Whether the window presents the internal download shelf page
    /// (leg 137, D144 — features.md C6's consumer wiring): the page
    /// builds from the D142 download store and the form submissions
    /// intercept — the search, the per-row delete, and the clear-all
    /// forms re-render the listing instead of navigating (the page is
    /// internal: no fetch target). `false` for every document-source
    /// page; a navigation resets it (the listing never outlives the
    /// page that built from it).
    downloads_page: bool,
    /// Whether the window presents the internal settings page (leg 152,
    /// D160 — features.md C11's surface): the page builds from the D160
    /// settings store and the form submissions intercept — the per-setting
    /// set forms re-render the page instead of navigating (the page is
    /// internal: no fetch target). `false` for every document-source
    /// page; a navigation resets it (the page never outlives the page
    /// that built from it).
    settings_page: bool,
    /// The query the currently presented internal listing was rendered
    /// for (leg 138, D145): the search rides it, and the delete/clear
    /// re-renders preserve it (the user keeps the search context across
    /// row deletions and clears). Every navigation resets it (the
    /// listing's search context never outlives the page — the same
    /// posture as the listing markers above). `None` while no query
    /// rides the presented listing (the initial presentation and every
    /// document-source page).
    presented_query: Option<String>,
    /// The presented document's enforced Content Security Policy (leg 74,
    /// D82): delivered from the document's response headers, reset on
    /// every navigation (a policy never outlives the document that
    /// delivered it). `None` when the document carries no policy — or the
    /// header failed to parse (reported, the D26 posture).
    csp: Option<CspPolicy>,
    /// The presented document's report-only policy (D82): violations
    /// report but do not block (the `Content-Security-Policy-Report-Only`
    /// delivery); `None` when the document carries none.
    csp_report_only: Option<CspPolicy>,
    /// The profile storage store (leg 71, D79; the D161 binding):
    /// the `rowser-storage` database the realm's `localStorage` writes
    /// drain into, the hydration preload reads from, and the app's
    /// feature surfaces read (the internal pages' form intercepts +
    /// the D161 settings consumers + the omnibox's profile-level
    /// reads). The store rides every entry shape (the run hoists the
    /// open — D161); the realm's binding stays origin-only (a
    /// file/default/listing page binds no origin — `storage_origin`
    /// rides `None`). `None` only when the store failed to open (the
    /// D26 degrade — reported, the run survives without storage).
    pub(crate) storage: Option<Storage>,
    /// The origin the current realm's storage surface is bound to (D79):
    /// the key local writes drain under and the session map is keyed by.
    /// `None` while the realm carries no storage binding.
    storage_origin: Option<String>,
    /// The per-run session map (D79): `sessionStorage` entries keyed by
    /// origin, surviving same-tab navigations (the browser shape — the
    /// realm restarts per navigation, the map does not). Never persisted
    /// (the session map rides memory only).
    session_storage: BTreeMap<String, Vec<(String, String)>>,
    /// The host the current realm's cookie surface is bound to (leg 76,
    /// D84): the setting origin the realm's `document.cookie` writes
    /// drain under. `None` while the realm carries no cookie binding
    /// (the file/default-page posture — no URL, no origin).
    cookie_host: Option<String>,
    /// The profile cookie-file path (D80): `None` for the file/default
    /// entries (no navigation surface) or when no profile directory
    /// resolves (the load already reported) — cookie persistence degrades
    /// to memory only (the D26 posture).
    cookie_path: Option<PathBuf>,
    /// The jar revision the cookie file last reflected (D80 — the save
    /// gate: the jar's `revision` counts inserts; the save points write
    /// only when it moved past this value).
    cookies_saved_revision: u64,
    /// The downloads directory (leg 144 — the download transfer v0;
    /// the D161 settings consumer): the shell's download manager writes
    /// under it — the settings store's `downloads_dir` value when set
    /// (the absolute path; the relative fails closed —
    /// [`read_downloads_dir`]), else the profile default
    /// ([`profile_downloads_dir`]). `None` when neither resolves (the
    /// download gate reports + survives — the D26 posture) or for the
    /// headless WPT runner (test infrastructure — the real profile
    /// never sees test writes).
    downloads_dir: Option<PathBuf>,
    /// The WebSocket connector (leg 92, D100): the D99 transport's
    /// connector for the realm's `WebSocket` opens — the URL entry shares
    /// one production connector with the navigation surface; the
    /// file/default entries carry none — their opens fail as error events
    /// (the D76 client-less posture).
    ws_connector: Option<Arc<SocketConnector>>,
    /// The live WebSocket sessions (leg 92, D100): the D99 transport
    /// sessions the realm's `WebSocket` instances ride — keyed by the
    /// realm instance's store id. The tick pumps them every pass they
    /// live; they die with the realm (the realm restarts per navigation
    /// — the D94 posture).
    ws_sessions: Vec<WsSession>,
    /// The media host state (leg 165, D173 — the Phase 5 host-wiring leg):
    /// the per-realm drive record + the clock base — the window-level
    /// state that dies with the realm swap (the D100 ws_sessions
    /// precedent — the reset rides the three realm-restart sites; the
    /// per-tab survival rides a recorded refinement).
    media_host: media::MediaHostState,
    /// The window's audio output sink (leg 187, D195 — the Phase 5
    /// output seat): the D8 device surface the playback tick pushes
    /// decoded frames through. `None` degrades honestly (the headless
    /// entries + the device-less band ride no sink — the element clock
    /// still advances, the D26 posture). The production windowed entry
    /// opens the default output device; the test pins inject a recording
    /// sink (the hermetic posture — no device in unit tests).
    audio_sink: Option<Box<dyn rowser_media::output::AudioSink>>,
    /// The scroll state of the presented page (D37); the placeholder's
    /// state has zero scrollable range.
    scroll: ScrollState,
    /// The focus state of the presented page (leg 21): which run a click
    /// focused; nothing is focusable on the placeholder.
    focus: FocusState,
    /// The form-editing state of the presented page (leg 24): the editable
    /// value and caret of the edited controls, keyed by run path; empty
    /// until the first key reaches a focused editable control.
    form: FormState,
    /// The last cursor position in window coordinates (physical px,
    /// window top-left — winit's [`WindowEvent::CursorMoved`] space);
    /// `MouseInput` carries no position, so a press consumes the last one.
    cursor: Option<PhysicalPosition<f64>>,
    /// The window surface size in physical px; `(0, 0)` until the window
    /// reports a size. The click mapping stretches the surface onto the
    /// raster canvas ([`hit::window_to_document`], D48).
    surface: (u32, u32),
    /// The raster canvas size in physical px: the size a real content page
    /// is laid out and rasterized at — the surface size minus the chrome
    /// band's height (leg 40, D48; leg 148, D156), or the fixed sample size
    /// for a degenerate resize.
    canvas: (u32, u32),
    /// The chrome band height in physical px (D156): the window's top rows
    /// the chrome occupies; the page viewport is the surface minus the
    /// band. The production window wires [`crate::chrome::BAND_HEIGHT_PX`];
    /// the test helpers and the headless-windowed state ride a zero band
    /// (the injection-seam shape — the existing pins keep their geometry).
    band_height: u32,
    /// The chrome theme (leg 153, D161 — features.md C11's theme item):
    /// the settings store's `theme` value decoded at the run's construction
    /// ([`read_theme`] — the unset value rides [`crate::chrome::Theme::default`],
    /// the unknown fails closed to it — the caller reports). The band +
    /// the nav arrows ride it at every paint; the settings page's write
    /// re-resolves it immediately (the browser shape — the theme change
    /// never waits for the next launch). The test helpers ride the
    /// default (the pre-theme posture).
    theme: chrome::Theme,
    /// The window's tabs (leg 154, D162 — features.md C1's core): the
    /// tab model's state bundles — each tab owns its document-state
    /// bundle (the page, the realm, the bindings, the listing markers,
    /// the scroll offset, the label source) + its per-tab session stack
    /// (the D157 stack rides the tab — features.md C3's per-tab shape).
    /// The window presents [`Self::active_tab`]; switching freezes the
    /// active tab's live state into its bundle + thaws the target's
    /// bundle back (the D162 freeze/thaw shape — the realm survives the
    /// switch, the page-load scripts never re-run). The strip never
    /// empties: the entry seeds one tab + the close/new actions keep the
    /// invariant (closing the last tab opens a fresh one).
    pub(crate) tabs: Vec<tabs::Tab>,
    /// The active tab's index (leg 154, D162): the tab the window
    /// presents. The nav controls' action + the session stack's pushes
    /// ride [`Self::tabs`]'s active entry directly.
    pub(crate) active_tab: usize,
    /// The agent control surface (leg 167 — the charter P1 control
    /// plane, D49): the localhost line listener the tick pumps. `None`
    /// is the default posture (the surface is opt-in via `--control`).
    /// App-lifetime state — the listener outlives the realm swap (the
    /// commands drive the window state, not the realm — the D49 thin
    /// control plane's discipline).
    control: Option<control::ControlListener>,
    /// The stdio MCP transport (leg 174 — the charter P1 control plane,
    /// D182): the newline-delimited JSON-RPC over stdin/stdout the tick
    /// pumps (the MCP spec's first standard transport — the shared
    /// router rides; stdout carries only the protocol). `None` is the
    /// default posture (the surface is opt-in via `--control-stdio`;
    /// the flag coexists with `--control`/`--webdriver`). App-lifetime
    /// state — the transport outlives the realm swap.
    control_stdio: Option<control_stdio::StdioTransport>,
    /// The Streamable HTTP MCP transport (leg 176 — the charter P1
    /// control surface, D184): the localhost HTTP listener carrying the
    /// MCP `/mcp` endpoint the tick pumps (the MCP spec's second
    /// standard transport — the shared router rides). `None` is the
    /// default posture (the surface is opt-in via `--control-http`;
    /// the flag coexists with `--control`/`--control-stdio`/
    /// `--webdriver`). App-lifetime state — the listener outlives the
    /// realm swap.
    control_http: Option<control_http::ControlHttpListener>,
    /// The WebDriver endpoint (leg 168 — the charter P1 control plane,
    /// D49/D176): the localhost HTTP listener the tick pumps (the
    /// WebDriver classic wire protocol over the from-scratch HTTP
    /// codec). `None` is the default posture (the surface is opt-in via
    /// `--webdriver`; the flag coexists with `--control` — the two
    /// surfaces bind independently). App-lifetime state — the listener
    /// outlives the realm swap.
    webdriver: Option<webdriver::WebDriverListener>,
    /// The omnibox's focus state (leg 150, D158 — features.md C2's input
    /// slice): `true` while the band's address-bar input carries the
    /// keyboard. The click on the band's omnibox rect focuses it (the
    /// buffer seeds at the current URL — the browser shape); a click
    /// outside the box, the Escape key, or a submitted entry unfocuses
    /// (the buffer drops — the unfocused paint reads the base URL).
    omnibox_focused: bool,
    /// The omnibox's text buffer (leg 150, D158): the entered URL text
    /// while focused. Meaningful only while [`Self::omnibox_focused`] —
    /// the unfocused paint reads the base URL instead (the browser
    /// shape: the address bar shows the presented page's URL at rest).
    omnibox_text: String,
    /// The omnibox suggestion list (leg 151, D159 — features.md C4's
    /// second half: "visited state feeds omnibox suggestions"): the URLs
    /// the bookmark + visit stores suggest for the focused buffer —
    /// bookmarks first (newest-first within each), then visits,
    /// deduplicated by URL, capped by the panel capacity. Meaningful
    /// only while [`Self::omnibox_focused`]; the list recomputes on every
    /// buffer edit (the selection resets with it).
    omnibox_suggestions: Vec<String>,
    /// The selected suggestion's index (leg 151, D159): the keyboard
    /// selection over [`Self::omnibox_suggestions`] — `None` while no row
    /// is selected (the arrow keys move it; Enter navigates to the
    /// selection or submits the buffer with none). Resets on every
    /// recompute + the focus drop.
    omnibox_selected: Option<usize>,
    /// The open context menu (leg 156, D164 — features.md C12's v0
    /// shape): the right button's menu over the page region — the item
    /// vocabulary (the hit target's link items + the session stack's
    /// page items) + the panel rect (clamped at the open). `None` while
    /// no menu is open; every click/Escape/scroll/resize/tab mutation
    /// dismisses it (the recorded shape — the D159 panel-intercept
    /// posture extends).
    context_menu: Option<chrome::ContextMenu>,
    /// The D165 crash-injection seam (the injection-seam shape — the
    /// test pins drive the crash-containment seam's `Err` arm through
    /// it; the production never sets it — every construction site rides
    /// `None`). When set, the tab's work body panics with this message
    /// at its head; the `take` shape fires the probe once (the recovery
    /// navigation rides the real path).
    crash_probe: Option<String>,
    /// The page to present: the real content raster at the current scroll
    /// offset (leg 17, D36; leg 18, D37), stretched to the surface (D26 v0
    /// semantics). Crate-visible for the capture seams (the D180 `page`
    /// promotion precedent — leg 173's screenshot capture rides it).
    pub(crate) framebuffer: Framebuffer,
}

impl WindowApp {
    /// Presents one frame when the GPU path is active (no-op in fallback
    /// mode or after degrading).
    fn render_frame(&mut self) {
        if self.degraded {
            return;
        }
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        if let Err(err) = renderer.render() {
            // Degrade once (D26): keep the window, stop presenting.
            eprintln!("rowser-app: swapchain degraded ({err}); keeping window without rendering");
            self.degraded = true;
        }
    }

    /// Applies one scroll input: on a change, re-rasterizes the built page
    /// at the new offset and re-uploads (D37). No-op without a built page.
    fn apply_scroll(&mut self, input: ScrollInput) {
        // An open context menu dismisses on scroll (leg 156, D164 — the
        // browser shape: the menu anchors the window point; the page
        // scrolls beneath it). The scroll rides the dismissal (the
        // user's intent on the page survives).
        let dismissed = self.context_menu.take().is_some();
        if self.scroll.apply(input) {
            self.present();
        } else if dismissed {
            self.repaint();
        }
    }

    /// One windowed event-loop tick (leg 66, D74 + leg 67, D75 + leg 71,
    /// D79 + leg 76, D84 + leg 92, D100): advance the realm's virtual
    /// clock to the wall time since the surface was built, fire the due
    /// timers, drain the queued fetch requests, drain the queued storage
    /// writes, apply the queued `document.cookie` writes and re-push the
    /// jar's visible header, drain the queued WebSocket opens/sends and
    /// pump the live sessions, and drain microtasks.
    /// Report-and-continue (the D26/D73 posture): each failing step
    /// reports and the window survives — a throwing timer's pass ends at
    /// the D56 semantics (its entry is consumed; the remaining due timers
    /// stay queued for the next tick).
    fn tick_scripts(&mut self) {
        let elapsed_ms = u64::try_from(self.script_epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.tick_scripts_at(elapsed_ms);
    }

    /// The tick core over an explicit realm-clock value — the test seam
    /// (the production path derives it from [`Self::script_epoch`]'s wall
    /// time). No-op without a script surface (the recorded placeholder
    /// state, D24).
    fn tick_scripts_at(&mut self, elapsed_ms: u64) {
        // Scoped borrows: each step reborrows the surface — the drain
        // step ([`Self::drain_fetches`]) also borrows the navigation
        // surface.
        {
            let Some(script) = self.script.as_mut() else {
                return;
            };
            if let Err(err) = script.set_clock(elapsed_ms) {
                eprintln!("rowser-app: the script tick could not advance the clock ({err})");
                return;
            }
        }
        if let Some(script) = self.script.as_mut()
            && let Err(err) = script.run_due_timers()
        {
            eprintln!("rowser-app: a script timer failed during the tick ({err})");
        }
        // D75 + D76: the fetch drain — the tick bridges the realm's
        // queued requests (fetch promises and XHR instances share the
        // queue) to the navigation surface's client.
        self.drain_fetches();
        // D79: the storage drain — the tick applies the realm's queued
        // localStorage/sessionStorage writes to the profile store and
        // the per-run session map.
        self.drain_storage();
        // D84: the cookie drain — the tick applies the realm's queued
        // `document.cookie` writes to the jar and re-pushes the jar's
        // script-visible header into the realm's mirror (the fetch
        // drain's Set-Cookie headers land host-side; the mirror tracks
        // the jar).
        self.drain_cookies();
        // D100: the WebSocket drain — the tick bridges the realm's queued
        // WebSocket opens/sends onto the D99 transport and pumps the live
        // sessions (the lifecycle comes back through the realm's delivery
        // seam — readyState + the on* handlers).
        self.drain_websockets();
        if let Some(script) = self.script.as_mut()
            && let Err(err) = script.run_jobs()
        {
            eprintln!("rowser-app: the script tick's job checkpoint failed ({err})");
        }
        // D95: the location navigation drain — the tick bridges the
        // realm's queued location navigation (`location.assign`/
        // `replace`/`reload`/the `href` setter) onto the navigation
        // surface. A navigation replaces the realm and the presented page
        // (the fresh surface presents itself — the D68 posture), so the
        // realm-sync is skipped (the new surface's page-load writes ride
        // the next tick's sync — the D83 posture).
        if self.drain_navigations() {
            return;
        }
        // D173: the media host wiring — the tick discovers the realm's
        // media elements (the D172 discovery seam), advances the playing
        // postures' clock, and drives the pending loads through the
        // D169/D170/D171 layers (the feed seams carry the metadata + the
        // clock back). The realm→layout sync rides after it — the media
        // events' listener writes land on the presented page.
        self.tick_media(elapsed_ms);
        // D83: the realm→layout sync — the DOM writes the tick's steps
        // made (timer/fetch/XHR handler writes, the classList surface)
        // ride the page: the snapshot's signature gate decides the
        // re-layout.
        self.sync_realm_to_page();
    }

    /// One windowed media host pass (leg 165, D173): the discovery pass
    /// (the D172 load-intent read) over the realm's media elements; the
    /// clock pass advances the playing postures over the tick delta (the
    /// D172 advance-time feed — the snapshot pre-dates the load pass, so
    /// an autoplay element starts at zero this pass and rides the next
    /// tick's delta); the load pass drives the pending loads through the
    /// D169/D170/D171 layers and feeds the decoder duration back through
    /// the D172 metadata seam (autoplay starts playback at the feed —
    /// the D167 shape); the captions fetch pass (leg 180, D188) drives
    /// every paired track's source through the D170 loader + the D186
    /// parser and stores the cue list paired through the D187 which-th
    /// token.
    ///
    /// Report-and-continue (the D26 posture): a failing step reports and
    /// the window survives; a stale tree-order index fail-closes the
    /// feed (the D172 recorded index-shape refinement — the enumeration
    /// re-walks per feed call).
    /// Pumps the agent control surface over the tick (leg 167 — the
    /// charter P1 control plane, D49): the listener reads the pending
    /// session's messages, dispatches the MCP commands over the window
    /// state, and queues the responses. Report-and-continue (the D26
    /// posture — the listener owns its failure bands).
    fn tick_control(&mut self) {
        // The take/restore shape: the listener's pump borrows the
        // window state (the commands drive it), so the listener rides
        // out of the struct for the pump (no reentrancy — pump never
        // re-enters the tick).
        if let Some(mut listener) = self.control.take() {
            listener.pump(self);
            self.control = Some(listener);
        }
    }

    /// Pumps the stdio MCP transport over the tick (leg 174 — the
    /// charter P1 control plane, D182): the transport drains the
    /// reader channel's pending frames, dispatches them over the window
    /// state through the shared router, and writes the responses to
    /// stdout (the protocol writer — the transport's diagnostics ride
    /// stderr). Report-and-continue (the D26 posture — the transport
    /// owns its failure bands); the take/restore shape rides the
    /// control sibling (a closed transport drops — the window survives).
    fn tick_control_stdio(&mut self) {
        if let Some(mut transport) = self.control_stdio.take() {
            let stdout = std::io::stdout();
            let mut out = stdout.lock();
            if !transport.pump(self, &mut out) {
                self.control_stdio = Some(transport);
            }
        }
    }

    /// Pumps the Streamable HTTP MCP transport over the tick (leg 176
    /// — the charter P1 control surface, D184): the listener reads the
    /// pending connection's HTTP requests, dispatches the MCP messages
    /// over the window state through the shared router, and queues the
    /// serialized responses. Report-and-continue (the D26 posture — the
    /// listener owns its failure bands); the take/restore shape rides
    /// the control sibling.
    fn tick_control_http(&mut self) {
        if let Some(mut listener) = self.control_http.take() {
            listener.pump(self);
            self.control_http = Some(listener);
        }
    }

    /// Pumps the WebDriver endpoint over the tick (leg 168 — the
    /// charter P1 control plane, D49/D176): the listener reads the
    /// pending connection's HTTP requests, dispatches the WebDriver
    /// commands over the window state through the shared control
    /// vocabulary, and queues the serialized responses. Report-and-
    /// continue (the D26 posture — the listener owns its failure
    /// bands); the take/restore shape rides the control sibling.
    fn tick_webdriver(&mut self) {
        if let Some(mut listener) = self.webdriver.take() {
            listener.pump(self);
            self.webdriver = Some(listener);
        }
    }

    fn tick_media(&mut self, elapsed_ms: u64) {
        // The discovery pass (the D172 seam's read side).
        let intents = {
            let Some(script) = self.script.as_mut() else {
                return;
            };
            match script.media_load_intents() {
                Ok(intents) => intents,
                Err(err) => {
                    eprintln!("rowser-app: the media tick could not read the load intents ({err})");
                    return;
                }
            }
        };
        if intents.is_empty() {
            // The clock base still rides every pass (a later pass may add
            // elements — the delta stays honest).
            self.media_host.clock_delta_seconds(elapsed_ms);
            self.media_host.playing = false;
            return;
        }
        // The clock pass: the playing postures over the tick delta.
        let delta = self.media_host.clock_delta_seconds(elapsed_ms);
        if delta > 0.0 {
            let playing: Vec<usize> = intents
                .iter()
                .filter(|intent| intent.state == "playing")
                .map(|intent| intent.which)
                .collect();
            if let Some(script) = self.script.as_mut() {
                for which in playing {
                    if let Err(err) = script.media_advance_time(which, delta) {
                        eprintln!(
                            "rowser-app: the media tick could not advance element {which} ({err})"
                        );
                    }
                }
            }
        }
        // The load pass: the pending loads drive through the Phase 5
        // layers; the decoder duration feeds the metadata seam.
        for intent in &intents {
            if intent.state != "loading" {
                continue;
            }
            let Some(src) = intent.src.as_deref().filter(|src| !src.trim().is_empty()) else {
                continue;
            };
            if !self.media_host.should_drive(intent.which, src) {
                continue;
            }
            // The D195 output seat: a claimed re-load stops the previous
            // payload's queued audio (the new resource takes over — the
            // sink-less band rides the skip).
            if self.media_host.stop_output(intent.which)
                && let Some(sink) = self.audio_sink.as_mut()
            {
                sink.flush();
            }
            let outcome = {
                let client = self.navigation.as_mut().map(Navigation::client_mut);
                media::drive_load(intent, self.base_url.as_ref(), client, wall_now_ms())
            };
            match outcome {
                Ok(drive) => {
                    // The D195 output seat: the decoded payload stores
                    // for the output pass (the WebM band rides `None` —
                    // the codec decoders ride later legs per the
                    // D193/D194 recorded maps).
                    if let Some(pcm) = drive.pcm {
                        self.media_host.note_pcm(intent.which, pcm);
                    }
                    let Some(script) = self.script.as_mut() else {
                        break;
                    };
                    match script.media_note_metadata(intent.which, drive.duration) {
                        Ok(()) => self.media_host.note_settled(intent.which),
                        Err(err) => {
                            eprintln!(
                                "rowser-app: the media tick could not feed element {}'s metadata ({err})",
                                intent.which
                            );
                        }
                    }
                }
                Err(err) => {
                    eprintln!("rowser-app: the media tick could not drive {src:?} ({err})");
                }
            }
        }
        // The output pass (leg 187 — the D195 seat): the playing elements
        // with a decoded payload push their position-derived window
        // through the sink at the element's gain. The pass re-reads the
        // postures fresh (the D178 cadence's re-read shape — the clock
        // pass advanced the positions + the load pass can start
        // autoplay this tick, so the discovery read above is stale).
        // The sink-less band degrades honestly (the headless entries +
        // the device-less posture — the element clock still rides).
        // The decision rides the pure `output_action` core (the
        // transition bands re-prime on the seek/loop/re-load
        // discontinuities; the pause band flushes; the ended band lets
        // the queue drain). Report-and-continue (the D26 posture).
        if let Some(sink) = self.audio_sink.as_mut() {
            let fresh = self
                .script
                .as_mut()
                .and_then(|script| match script.media_load_intents() {
                    Ok(intents) => Some(intents),
                    Err(err) => {
                        eprintln!(
                            "rowser-app: the media output pass could not read the postures ({err})"
                        );
                        None
                    }
                });
            if let Some(fresh) = fresh {
                for intent in &fresh {
                    let Some(record) = self.media_host.pcm_record_mut(intent.which) else {
                        continue;
                    };
                    match media::output_action(record, intent, delta) {
                        media::OutputAction::Push {
                            flush_first,
                            start_sample,
                            end_sample,
                            gain,
                        } => {
                            if flush_first {
                                sink.flush();
                            }
                            if end_sample > start_sample {
                                let scaled: Vec<f32> = record.payload.samples
                                    [start_sample..end_sample]
                                    .iter()
                                    .map(|sample| sample * gain)
                                    .collect();
                                sink.write_samples(&scaled);
                            }
                        }
                        media::OutputAction::Flush => {
                            sink.flush();
                        }
                        media::OutputAction::Idle => {}
                    }
                }
            }
        }
        // The captions fetch pass (leg 180 — the D188 slice): the D187
        // discovery seam's consumer — every paired track with a present
        // source drives through the D170 loader + the D186 parser; the
        // cue store pairs the cues with the media element through the
        // element-map id (the D189 token — reshaped from the D188
        // which-th token at the display seat). Orphan tracks (no media
        // ancestor) ride the recorded ignore posture — the host leg
        // never rides a fabricated pairing. The fetch-once gate stops
        // the re-fetch (the identical source never re-drives).
        let track_intents =
            self.script
                .as_mut()
                .and_then(|script| match script.media_track_intents() {
                    Ok(intents) => Some(intents),
                    Err(err) => {
                        eprintln!(
                            "rowser-app: the media tick could not read the track intents ({err})"
                        );
                        None
                    }
                });
        if let Some(track_intents) = track_intents {
            for (track_which, intent) in track_intents.iter().enumerate() {
                let Some(media_which) = intent.media_which else {
                    continue;
                };
                let Some(src) = intent.src.as_deref().filter(|src| !src.trim().is_empty()) else {
                    continue;
                };
                if !self.media_host.should_drive_track(track_which, src) {
                    continue;
                }
                let outcome = {
                    let client = self.navigation.as_mut().map(Navigation::client_mut);
                    media::drive_track_fetch(intent, self.base_url.as_ref(), client, wall_now_ms())
                };
                match outcome {
                    Ok(cues) => {
                        // The D191 host feed: the cue list crosses into
                        // the realm before the ready-state LOADED feed —
                        // a script observing the loaded posture sees the
                        // cues already riding (the feed is keyed by the
                        // track's tree-order index, independent of the
                        // display pairing's unresolvable-id band below).
                        let Some(script) = self.script.as_mut() else {
                            break;
                        };
                        if let Err(err) = script
                            .media_note_track_cues(track_which, &media::track_cue_feeds(&cues))
                        {
                            eprintln!(
                                "rowser-app: the media tick could not feed track {track_which}'s cue list ({err})"
                            );
                        }
                        // The D190 host feed: the successful parse moves
                        // the TextTrack ready state to LOADED (2) before
                        // the store pairing — the realm surface observes
                        // the fetch outcome independently of the display
                        // pairing's unresolvable-id band.
                        if let Err(err) = script.media_note_track_ready(track_which, 2) {
                            eprintln!(
                                "rowser-app: the media tick could not feed track {track_which}'s ready state ({err})"
                            );
                        }
                        // The D189 pairing: the record rides the media
                        // element's element-map id (the display leg's
                        // identity space — the D188 which-th token gave
                        // way at the store). An unresolvable id (the
                        // uncommitted realm-created shape) skips the
                        // store honestly — the gate stays claimed (the
                        // D173 failed-record posture extends).
                        let media_id = match script.media_element_ids() {
                            Ok(ids) => ids.get(media_which).copied().flatten(),
                            Err(err) => {
                                eprintln!(
                                    "rowser-app: the captions tick could not read the media element ids ({err})"
                                );
                                None
                            }
                        };
                        match media_id {
                            Some(media_id) => self.media_host.note_track_cues(
                                track_which,
                                media::TrackCueRecord {
                                    media_id,
                                    src: src.to_owned(),
                                    cues,
                                },
                            ),
                            None => {
                                eprintln!(
                                    "rowser-app: the track's media ancestor carries no element-map id ({src:?}) — the cues stay unpaired (the gate stays claimed)"
                                );
                            }
                        }
                    }
                    Err(err) => {
                        // The D190 host feed: the failure moves the
                        // TextTrack ready state to ERROR (3). The gate
                        // stays claimed — the identical source never
                        // re-drives (the D173 failed-record posture).
                        if let Some(script) = self.script.as_mut()
                            && let Err(feed_err) = script.media_note_track_ready(track_which, 3)
                        {
                            eprintln!(
                                "rowser-app: the media tick could not feed track {track_which}'s ready state ({feed_err})"
                            );
                        }
                        eprintln!(
                            "rowser-app: the media tick could not fetch the track source {src:?} ({err})"
                        );
                    }
                }
            }
        }
        // The cue-event pass (leg 184 — the D192 seat): every track's
        // active set re-checks against the last-checked snapshot; a
        // changed set moves the snapshot + dispatches `cuechange` at the
        // track element (the D57/D61 model — the TimeMarchesOn posture:
        // the baseline silence rides the D191 feed seam, so the pre-play
        // posture never fires). Report-and-continue (the D26 posture).
        if let Some(script) = self.script.as_mut()
            && let Err(err) = script.media_check_cue_events()
        {
            eprintln!("rowser-app: the media tick could not check the cue events ({err})");
        }
        // The playback cadence (the D178 leg): the fresh posture read
        // drives the wake flag + the repaint — the load pass can start
        // playback (the autoplay feed) and the clock pass can end it, so
        // the flag rides the post-transition posture. The repaint rides
        // the was-or-now playing shape: the transition frame (the ended
        // posture's glyph swap) paints on the tick that observed it.
        let was_playing = self.media_host.playing;
        let now_playing = match self.script.as_mut() {
            Some(script) => match script.media_load_intents() {
                Ok(intents) => intents.iter().any(|intent| intent.state == "playing"),
                Err(err) => {
                    eprintln!("rowser-app: the media cadence could not read the postures ({err})");
                    false
                }
            },
            None => false,
        };
        self.media_host.playing = now_playing;
        if was_playing || now_playing {
            self.repaint();
        }
    }

    /// One windowed realm→layout sync pass (leg 75, D83): snapshot the
    /// realm, compare the canonical signature against the baseline the
    /// presented layout represents, and on a change re-lay-out the page
    /// from the snapshot document — committing the snapshot's element map
    /// (the identity pairing — the snapshot's document-order ids replace
    /// the parser's ids in the presented tree), resetting the interaction
    /// state (a structural change invalidates every run path — the
    /// navigation posture, D68), re-clamping the scroll, and re-presenting.
    ///
    /// Report-and-continue (the D26/D73 posture): a seam failure reports
    /// and the window survives with the presented page — the baseline
    /// stands, so the next tick retries. An unchanged realm is a no-op
    /// (the signature gate).
    fn sync_realm_to_page(&mut self) {
        let Some(baseline) = self.realm_signature.clone() else {
            return;
        };
        let snapshot = {
            let Some(script) = self.script.as_mut() else {
                return;
            };
            match script.document_snapshot() {
                Ok(snapshot) => snapshot,
                Err(err) => {
                    eprintln!("rowser-app: the script tick could not snapshot the realm ({err})");
                    return;
                }
            }
        };
        if snapshot.signature == baseline {
            return;
        }
        let RealmSnapshot {
            document,
            signature,
        } = snapshot;
        let (width, height) = self.canvas;
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        {
            let Some(page) = self.page.as_mut() else {
                return;
            };
            if let Err(err) = page.replace_document(document, width, &text) {
                eprintln!(
                    "rowser-app: the script tick could not re-lay-out the page from the realm snapshot ({err})"
                );
                return;
            }
        }
        // The identity pairing: the element map commits with the re-layout
        // (the snapshot's ids only line up once the tree carries them).
        if let Some(script) = self.script.as_mut()
            && let Err(err) = script.commit_realm_snapshot()
        {
            eprintln!(
                "rowser-app: the script tick could not commit the realm snapshot's element map ({err})"
            );
        }
        // The interaction state resets (the navigation posture — a
        // structural change invalidates every run path, D68) and the
        // scroll re-clamps to the re-laid-out content.
        self.focus = FocusState::new();
        self.form = FormState::new();
        if let Some(page) = self.page.as_ref() {
            self.scroll.resize(page.content_height(), height as f32);
        }
        self.realm_signature = Some(signature);
        self.repaint();
    }

    /// One windowed fetch-drain pass (leg 67, D75; the D76 XHR entries
    /// ride the same queue — one snapshot drains both shapes): ride each
    /// queued request through the navigation surface's client (the cookie
    /// jar and redirect policy ride unchanged — D65/D66), under the D81
    /// cross-origin policy ([`Self::ride_pending_fetch`]), and settle every
    /// request — fetch promises resolve/reject (D75), XHR instances settle
    /// over the realm-side handlers (D76).
    ///
    /// One pass per tick (the recorded v0 posture): a `.then` chain
    /// longer than one pass leaves the next link pending — the wake
    /// arming ([`Self::next_wake`]) sees it and the next tick's drain
    /// settles it. Report-and-continue (the D26 posture): a seam failure
    /// reports and the window survives; a page without a navigation
    /// surface (the file/default entries — the D68 recorded state)
    /// rejects its fetches as network errors.
    fn drain_fetches(&mut self) {
        let pending = {
            let Some(script) = self.script.as_mut() else {
                return;
            };
            match script.pending_fetches() {
                Ok(pending) => pending,
                Err(err) => {
                    eprintln!("rowser-app: the script tick could not read pending fetches ({err})");
                    return;
                }
            }
        };
        if pending.is_empty() {
            return;
        }
        // The cookie clock: the shell's wall time (the D56 posture — the
        // net stack stays host-driven; the navigation surface feeds the
        // same clock for navigations).
        let now_ms = wall_now_ms();
        for fetch in pending {
            let outcome = self.ride_pending_fetch(&fetch, now_ms);
            let Some(script) = self.script.as_mut() else {
                return;
            };
            if let Err(err) = script.settle_fetch(fetch.id, outcome) {
                eprintln!(
                    "rowser-app: the script tick could not settle fetch {} ({err})",
                    fetch.id
                );
            }
        }
        // D80: the drained responses may have set cookies (the client
        // stores them per hop); the revision gate keeps an unchanged jar
        // off the file — the tick must not rewrite it per pass.
        self.persist_cookies();
    }

    /// The location navigation drain (leg 87, D95): the tick bridges the
    /// realm's queued location navigation (`location.assign`/`replace`/
    /// `reload`/the `href` setter — the D95 single last-write-wins slot)
    /// onto the navigation surface. One request per pass (the realm
    /// restarts per navigation — the D94 posture); the request is always
    /// taken (the slot empties — the wake gate stops), and a request the
    /// window cannot ride (no navigation surface — the file/default
    /// entries, D68; a malformed url) is dropped (reported). A failed
    /// navigation presents the error page over the presented page (the
    /// D151 shape — the failure becomes visible); the realm was
    /// replaced, so the caller skips the realm sync. A successful
    /// navigation replaces the realm and the presented page
    /// (`apply_navigated_result` presents), so the caller skips the
    /// realm-sync too. Report-and-continue (the D26 policy): the window
    /// survives every failure path. Returns whether a navigation-shaped
    /// presentation occurred (the navigation succeeded, or the error
    /// page presented over the failure).
    fn drain_navigations(&mut self) -> bool {
        let pending = {
            let Some(script) = self.script.as_mut() else {
                return false;
            };
            match script.take_navigation_request() {
                Ok(pending) => pending,
                Err(err) => {
                    eprintln!(
                        "rowser-app: the script tick could not read a pending navigation ({err})"
                    );
                    return false;
                }
            }
        };
        let Some(url_text) = pending else {
            return false;
        };
        // The realm resolved the url against the document URL (the D65
        // single source); the parse re-validates it here (a malformed
        // request is reported and dropped).
        let url = match Url::parse(&url_text) {
            Ok(url) => url,
            Err(err) => {
                eprintln!("rowser-app: the pending location navigation url is malformed ({err})");
                return false;
            }
        };
        // Without a navigation surface the request cannot ride (the
        // file/default entries — the D68 posture); the take already
        // emptied the slot, so the wake gate stops regardless.
        if self.navigation.is_none() {
            return false;
        }
        // The request-site context (leg 77, D85): a location navigation
        // is a top-level safe GET (the Lax top-level rule — the D85 site
        // gate; the link-navigation shape).
        let site = self.page_site(true, true);
        // The surface was just checked; this re-proves the `Some` for the
        // borrow checker rather than re-deciding policy.
        let Some(navigation) = self.navigation.as_mut() else {
            return false;
        };
        match navigation.navigate_with_site(&url, &site) {
            Ok(result) => {
                self.apply_navigated_result(result);
                true
            }
            // C13 (the D151 shape): the failure becomes visible — the
            // error page presents (the realm was replaced, so the caller
            // skips the realm sync); the stderr report stays the
            // host-side log.
            Err(err) => {
                eprintln!("rowser-app: location navigation to {url} failed ({err})");
                self.present_error_page(&url, &err)
            }
        }
    }

    /// The request-site context for the SameSite enforcement (leg 77,
    /// D85): the current page's host is the initiator (`None` for the
    /// file/default entries — no cross-site context exists, every cookie
    /// rides), the top-level flag says whether the request is a document
    /// load (the link/form paths) or a subresource fetch (the drain),
    /// and `safe_method` carries the request method's safety (the Lax
    /// top-level rule — [`Method::is_safe`]).
    fn page_site(&self, top_level_navigation: bool, safe_method: bool) -> RequestSite {
        RequestSite {
            initiator_host: self.base_url.as_ref().map(|page| page.host.clone()),
            top_level_navigation,
            safe_method,
        }
    }

    /// Rides one queued fetch through the net stack under the D81
    /// cross-origin policy (leg 73): the URL parses (a parse failure
    /// settles the fetch as a network error — the D75 posture), the page
    /// policy gates it before the wire (the mixed-content block; the
    /// non-simple cross-origin fail-closed — the preflight class has no
    /// v0 implementation), the Origin header rides the cross-origin
    /// request, and the CORS response gate decides visibility after it.
    ///
    /// The page policy keys off [`WindowApp::base_url`]: a page without a
    /// base URL (or an opaque-scheme one) carries no comparable origin —
    /// the request rides ungated (the D68 recorded shape; the production
    /// URL entry always tracks a base URL). The credentialed shape keys
    /// off the cookie jar — a request the jar would attach cookies to is
    /// credentialed (the v0 posture; the fetch-init `credentials` mode is
    /// a recorded refinement).
    fn ride_pending_fetch(&mut self, fetch: &PendingFetch, now_ms: u64) -> FetchOutcome {
        let url = match Url::parse(&fetch.url) {
            Ok(url) => url,
            Err(err) => {
                return FetchOutcome::NetworkError {
                    message: err.to_string(),
                };
            }
        };
        // The request-site context (leg 77, D85): the page is the
        // initiator (the drain is non-top-level); the method's safety
        // rides the request. Built before the navigation borrow — the
        // site context keys off `base_url`, the gate keys off the
        // surface.
        let site = self.page_site(false, fetch_method(&fetch.method).is_safe());
        let Some(navigation) = self.navigation.as_mut() else {
            return FetchOutcome::NetworkError {
                message: "the window has no fetch client for this page".to_owned(),
            };
        };
        // D81: the mixed-content gate (the N3 shape) — an https page
        // loading an http resource fails closed before the wire.
        if let Some(page) = self.base_url.as_ref()
            && is_mixed_content(page, &url)
        {
            return FetchOutcome::NetworkError {
                message: format!(
                    "mixed content blocked: the page at {page} cannot load the http resource {url}"
                ),
            };
        }
        // D82: the CSP gate — the document's connect policy decides the
        // request before the wire (the connect class: `connect-src`, the
        // `default-src` fallback). An enforced violation fails closed (the
        // fetch settles as a network error — the D81 settle shape); a
        // report-only violation reports and rides. The gate keys off the
        // document URL for `'self'`; a page without a base URL carries no
        // delivered policy (the policies ride http responses).
        if let (Some(base), Some(policy)) = (self.base_url.as_ref(), self.csp.as_ref())
            && let Some(violation) = csp_connect_check(policy, base, &url)
        {
            let message = violation.to_string();
            eprintln!("rowser-app: the CSP blocked a fetch ({message})");
            return FetchOutcome::NetworkError { message };
        }
        if let (Some(base), Some(policy)) = (self.base_url.as_ref(), self.csp_report_only.as_ref())
            && let Some(violation) = csp_connect_check(policy, base, &url)
        {
            eprintln!("rowser-app: the CSP report-only policy flagged a fetch ({violation})");
        }
        // D81: the origin comparison — same-origin rides ungated; a
        // cross-origin simple request rides with the Origin header and the
        // response gate; a non-simple cross-origin request fail-closes
        // (the preflight class is recorded, not implemented).
        let page_origin = self.base_url.as_ref().and_then(Url::origin);
        let cross_origin = page_origin
            .as_deref()
            .zip(url.origin().as_deref())
            .is_some_and(|(page_origin, request_origin)| page_origin != request_origin);
        let mut request = build_fetch_request(fetch, &url);
        let mut gate_origin: Option<String> = None;
        let mut credentialed = false;
        if cross_origin {
            if !is_simple_request(&request.method, &request.headers) {
                return FetchOutcome::NetworkError {
                    message: format!(
                        "cross-origin {} requires a CORS preflight, which v0 does not implement",
                        request.method
                    ),
                };
            }
            gate_origin = page_origin;
            // The credentialed shape rides the SameSite gate (leg 77,
            // D85): the jar attaches only what the site rules let ride —
            // a blocked Strict/Lax cookie makes the request
            // non-credentialed (the D81 shape's honest key).
            credentialed = navigation
                .jar()
                .header_with_site(&url, now_ms, &site)
                .is_some();
            if let Some(origin) = gate_origin.as_deref() {
                request.set_header("Origin", origin.to_owned());
            }
        }
        match navigation
            .client_mut()
            .fetch_with_site(&request, now_ms, &site)
        {
            Ok(response) => {
                // D81: the CORS response gate — a cross-origin response is
                // visible to script only when the headers admit the page.
                if let Some(page_origin) = gate_origin.as_deref()
                    && let Err(block) = cors_response_check(page_origin, &response, credentialed)
                {
                    return FetchOutcome::NetworkError {
                        message: block.to_string(),
                    };
                }
                FetchOutcome::Response {
                    status: response.status,
                    url: response.url.to_string(),
                    body: response.body,
                    // The D90 ride: the wire response's headers ride the
                    // settle — the fetch response exposes them, the XHR
                    // settle stores them on the instance.
                    headers: response.headers,
                }
            }
            Err(err) => FetchOutcome::NetworkError {
                message: err.to_string(),
            },
        }
    }

    /// One windowed storage drain pass (leg 71, D79): the tick takes the
    /// realm's queued writes and applies them — local writes to the
    /// profile store, session writes to the per-run session map
    /// ([`drain_storage_writes`]). The realm surface goes through a take
    /// for the pass (the drain borrows the storage fields alongside the
    /// script) and is restored after.
    fn drain_storage(&mut self) {
        let Some(mut script) = self.script.take() else {
            return;
        };
        drain_storage_writes(
            &mut script,
            &mut self.storage,
            self.storage_origin.as_deref(),
            &mut self.session_storage,
        );
        self.script = Some(script);
    }

    /// One windowed cookie drain pass (leg 76, D84): the tick takes the
    /// realm's queued `document.cookie` writes and applies them to the
    /// navigation surface's jar, then re-pushes the jar's script-visible
    /// header into the realm's mirror ([`drain_cookie_writes`]). The
    /// realm surface goes through a take for the pass (the drain borrows
    /// the navigation surface alongside the script) and is restored after.
    fn drain_cookies(&mut self) {
        let Some(mut script) = self.script.take() else {
            return;
        };
        drain_cookie_writes(
            &mut script,
            self.navigation.as_mut(),
            self.cookie_host.as_deref(),
            self.base_url.as_ref(),
            wall_now_ms(),
        );
        self.script = Some(script);
    }

    /// One windowed WebSocket drain pass (leg 92, D100): the tick bridges
    /// the realm's queued WebSocket opens and sends onto the D99
    /// transport — opens connect through the production connector (the
    /// URL entry shares the navigation surface's connector; a page
    /// without one fails its opens as error events — the D76 client-less
    /// posture), sends ride the live sessions, and every live session
    /// pumps (the non-blocking shape — an empty socket reads as no data,
    /// the D99 posture). The lifecycle comes back through the realm's
    /// delivery seam (readyState + the on* handlers). Report-and-continue
    /// (the D26 posture): a seam failure reports and the window survives.
    fn drain_websockets(&mut self) {
        // The opens: parse, connect, deliver the open (the pump pass
        // below carries the seed + the first frames).
        let opens = {
            let Some(script) = self.script.as_mut() else {
                return;
            };
            match script.take_websocket_opens() {
                Ok(opens) => opens,
                Err(err) => {
                    eprintln!(
                        "rowser-app: the script tick could not read pending WebSocket opens ({err})"
                    );
                    return;
                }
            }
        };
        for open in opens {
            self.open_websocket(open);
        }
        // The sends: ride the live sessions (an unknown id — the realm
        // replaced the instance or the entry was tampered — skips, the
        // D56 posture).
        let sends = {
            let Some(script) = self.script.as_mut() else {
                return;
            };
            match script.take_websocket_sends() {
                Ok(sends) => sends,
                Err(err) => {
                    eprintln!(
                        "rowser-app: the script tick could not read pending WebSocket sends ({err})"
                    );
                    return;
                }
            }
        };
        for send in sends {
            self.apply_websocket_send(send);
        }
        // The pumps: every live session drains its socket, the events
        // come back through the delivery seam, and the dead sessions
        // leave the list.
        self.pump_websockets();
    }

    /// Opens one queued WebSocket (leg 92, D100): parse the url, connect
    /// through the connector, and deliver the open; every failure
    /// delivers the browser's failure pairing (error + close 1006 — the
    /// D99 abnormal-closure territory).
    fn open_websocket(&mut self, open: WsOpenRequest) {
        let Some(connector) = self.ws_connector.as_ref() else {
            self.fail_websocket(open.id, "the window has no WebSocket client for this page");
            return;
        };
        let url = match Url::parse(&open.url) {
            Ok(url) => url,
            Err(err) => {
                self.fail_websocket(open.id, &format!("the WebSocket url is invalid: {err}"));
                return;
            }
        };
        match LiveWebSocket::connect(connector, &url) {
            Ok(socket) => {
                self.ws_sessions.push(WsSession {
                    id: open.id,
                    socket,
                });
                self.deliver_ws(open.id, "open", |script| {
                    script.deliver_websocket_open(open.id)
                });
            }
            Err(err) => {
                self.fail_websocket(open.id, &err.to_string());
            }
        }
    }

    /// Applies one queued WebSocket send (leg 92, D100): the text rides
    /// `send_text`, the close rides `send_close` (the D98 state
    /// machine's gates — the realm's boundary gates already passed); a
    /// send failure delivers the failure pairing. An unknown id skips
    /// (the realm replaced the instance or the entry was tampered — the
    /// D56 posture).
    fn apply_websocket_send(&mut self, send: WsSendRequest) {
        let is_close = matches!(send.send, WsSend::Close(..));
        let result = {
            let Some(session) = self
                .ws_sessions
                .iter_mut()
                .find(|session| session.id == send.id)
            else {
                return;
            };
            match send.send {
                WsSend::Text(text) => session.socket.send_text(&text),
                WsSend::Close(code, reason) => session.socket.send_close(code, &reason),
            }
        };
        if let Err(err) = result {
            self.fail_websocket(send.id, &err.to_string());
            return;
        }
        // The close moved the session to Closing (the D98 state — the
        // realm's readyState follows through the delivery seam).
        if is_close {
            self.deliver_ws(send.id, "closing", |script| {
                script.deliver_websocket_closing(send.id)
            });
        }
    }

    /// Delivers one WebSocket failure (leg 92, D100): the browser's
    /// pairing — `onerror` first, then `onclose` with 1006 and no clean
    /// close (the D99 abnormal-closure territory).
    fn fail_websocket(&mut self, id: u32, message: &str) {
        eprintln!("rowser-app: the WebSocket {id} failed: {message}");
        self.deliver_ws(id, "error", |script| script.deliver_websocket_error(id));
        self.deliver_ws(id, "close", |script| {
            script.deliver_websocket_close(id, Some(1006), "", false)
        });
    }

    /// One delivery-seam call with the D26 report-and-continue posture.
    fn deliver_ws(
        &mut self,
        id: u32,
        what: &'static str,
        deliver: impl FnOnce(&mut JsEngine) -> Result<(), ScriptError>,
    ) {
        let Some(script) = self.script.as_mut() else {
            return;
        };
        if let Err(err) = deliver(script) {
            eprintln!(
                "rowser-app: the script tick could not deliver the WebSocket {what} to {id} ({err})"
            );
        }
    }

    /// Pumps every live WebSocket session (leg 92, D100): the
    /// non-blocking drain (the D99 posture — an empty socket reads as no
    /// data), the events come back through the delivery seam (a binary
    /// message decodes lossily to UTF-8 — the D75 body posture), and the
    /// dead sessions leave the list (the socket closes with the session
    /// — the D99 no-leak posture).
    fn pump_websockets(&mut self) {
        let mut index = 0;
        while index < self.ws_sessions.len() {
            let id = self.ws_sessions[index].id;
            let pump = {
                let session = &mut self.ws_sessions[index];
                session.socket.pump()
            };
            match pump {
                Ok(events) => {
                    for event in events {
                        match event {
                            WsEvent::Message(WsMessage::Text(text)) => {
                                self.deliver_ws(id, "message", move |script| {
                                    script.deliver_websocket_message(id, &text)
                                });
                            }
                            WsEvent::Message(WsMessage::Binary(bytes)) => {
                                let text = String::from_utf8_lossy(&bytes).into_owned();
                                self.deliver_ws(id, "message", move |script| {
                                    script.deliver_websocket_message(id, &text)
                                });
                            }
                            WsEvent::Closed(close) => {
                                // The close handshake completed — the
                                // close was clean (the D98 posture; the
                                // empty echo reads the 1005 pseudo-code
                                // through the realm seam).
                                let (code, reason) = match close {
                                    Some((code, reason)) => (Some(code), reason),
                                    None => (None, String::new()),
                                };
                                self.deliver_ws(id, "close", move |script| {
                                    script.deliver_websocket_close(id, code, &reason, true)
                                });
                            }
                        }
                    }
                    let closed = { self.ws_sessions[index].socket.is_closed() };
                    if closed {
                        self.ws_sessions.remove(index);
                    } else {
                        index += 1;
                    }
                }
                Err(err) => {
                    // The dead session leaves the list; the socket
                    // closed with it (the D99 no-leak posture).
                    self.ws_sessions.remove(index);
                    self.fail_websocket(id, &err.to_string());
                }
            }
        }
    }

    /// Persists the cookie file when the jar changed (D80): the save
    /// points (link navigation, form submission, the fetch drain, the
    /// exit flush) ride it. Without a navigation surface (the
    /// file/default entries) or without a cookie path (no profile
    /// directory — the load already reported) it is a no-op.
    fn persist_cookies(&mut self) {
        let Some(navigation) = self.navigation.as_ref() else {
            return;
        };
        let revision = save_cookies_if_changed(
            navigation.jar(),
            self.cookies_saved_revision,
            self.cookie_path.as_deref(),
        );
        self.cookies_saved_revision = revision;
    }

    /// The earliest pending timer deadline in realm milliseconds, for
    /// arming the loop's next wake (D74). A seam failure reports and
    /// arms nothing — the tick's own pass reports the underlying store
    /// failure.
    fn next_timer_deadline_ms(&mut self) -> Option<u64> {
        let script = self.script.as_mut()?;
        match script.next_timer_deadline() {
            Ok(deadline) => deadline,
            Err(err) => {
                eprintln!(
                    "rowser-app: the script tick could not read the next timer deadline ({err})"
                );
                None
            }
        }
    }

    /// Whether the realm still carries queued requests after the tick's
    /// drain (leg 67, D75; the D76 XHR entries ride the same queue — the
    /// wake arming covers both shapes): a residual (a `.then` chain longer
    /// than one drain pass) arms the loop's next wake. A seam failure
    /// reports and arms nothing — the drain's own pass reports the
    /// underlying store failure.
    fn has_pending_fetches(&mut self) -> bool {
        let Some(script) = self.script.as_mut() else {
            return false;
        };
        match script.pending_fetches() {
            Ok(pending) => !pending.is_empty(),
            Err(err) => {
                eprintln!(
                    "rowser-app: the script tick could not read pending fetches for the wake ({err})"
                );
                false
            }
        }
    }

    /// Whether the realm carries a pending location navigation request
    /// (the D95 wake-gate sibling of [`Self::has_pending_fetches`] — the
    /// loop wakes immediately so the tick drains the request).
    fn has_pending_navigation(&mut self) -> bool {
        let Some(script) = self.script.as_mut() else {
            return false;
        };
        match script.has_pending_navigation() {
            Ok(pending) => pending,
            Err(err) => {
                eprintln!(
                    "rowser-app: the script tick could not read the pending navigation for the wake ({err})"
                );
                false
            }
        }
    }

    /// The loop's next wake (D74 + D75): the earliest of the run's exit
    /// deadline, the next pending timer deadline (mapped through the
    /// realm epoch), and an immediate wake while the realm carries
    /// residual pending fetches (a `.then` chain longer than one drain
    /// pass — the next tick's drain settles it); `None` when none exist
    /// — the loop blocks on events (the recorded idle posture). A
    /// deadline past the epoch's reachable range (an absurd timer delay)
    /// simply does not arm.
    fn next_wake(&mut self) -> Option<Instant> {
        let timer_wake = self.next_timer_deadline_ms().and_then(|deadline_ms| {
            self.script_epoch
                .checked_add(Duration::from_millis(deadline_ms))
        });
        let fetch_wake = self.has_pending_fetches().then(Instant::now);
        let nav_wake = self.has_pending_navigation().then(Instant::now);
        // D100: the live WebSocket sessions re-arm the loop at the pump
        // interval — the v0 shape has no socket readiness notification
        // (the D99 transport is caller-driven; the recorded refinement).
        let ws_wake = (!self.ws_sessions.is_empty()).then(|| Instant::now() + WS_PUMP_INTERVAL);
        // Leg 167 (D49): the control surface re-arms the loop at the
        // pump interval — the v0 shape has no socket readiness
        // notification (the D100 WS_PUMP_INTERVAL sibling). The leg-174
        // stdio transport re-arms with it (the reader thread frames
        // stdin independently; the window side pumps on the tick); the
        // leg-176 Streamable HTTP transport re-arms with it too (the
        // D184 sibling).
        let control_wake =
            (self.control.is_some() || self.control_stdio.is_some() || self.control_http.is_some())
                .then(|| Instant::now() + control::CONTROL_POLL_INTERVAL);
        // Leg 168 (D49/D176): the WebDriver endpoint re-arms the loop at
        // the pump interval (the D175 control-surface sibling).
        let webdriver_wake = self
            .webdriver
            .is_some()
            .then(|| Instant::now() + webdriver::WEBDRIVER_POLL_INTERVAL);
        // The playback cadence (leg 170, D178): a playing element
        // re-arms the loop at the repaint interval — the controls' bar
        // advances between repaints (the D100/D175 sibling shape).
        let media_wake = self
            .media_host
            .playing
            .then(|| Instant::now() + MEDIA_REPAINT_INTERVAL);
        [
            timer_wake,
            fetch_wake,
            nav_wake,
            ws_wake,
            control_wake,
            webdriver_wake,
            media_wake,
            self.deadline,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Rasterizes the built page at the current scroll offset below the
    /// Paints the chrome band's controls over the presented framebuffer
    /// (leg 149, D157): the nav buttons' enabled state rides the session
    /// stack (back at index > 0; forward at index < len - 1). The band-0
    /// shape is a no-op (the injection-seam posture — the test helpers +
    /// the headless-windowed state). Rides every raster site (present,
    /// repaint, resize) — the controls never outlive the frame.
    fn paint_chrome_controls(&mut self) {
        // The nav controls' enabled state rides the active tab's session
        // stack (the D162 per-tab shape — the stack rides the tab).
        let (back_enabled, forward_enabled) = {
            let tab = &self.tabs[self.active_tab];
            (
                !tab.session_stack.is_empty() && tab.session_index > 0,
                !tab.session_stack.is_empty() && tab.session_index + 1 < tab.session_stack.len(),
            )
        };
        chrome::paint_nav_controls(
            &mut self.framebuffer,
            self.band_height,
            back_enabled,
            forward_enabled,
            self.theme,
        );
        // The omnibox (leg 150, D158): the focused buffer rides, the
        // unfocused box reads the presented page's URL (the browser
        // shape — the address bar shows the current page at rest).
        let display = if self.omnibox_focused {
            self.omnibox_text.clone()
        } else {
            self.base_url
                .as_ref()
                .map(|url| url.to_string())
                .unwrap_or_default()
        };
        chrome::paint_omnibox(
            &mut self.framebuffer,
            self.band_height,
            self.canvas.0,
            &display,
            self.omnibox_focused,
            self.tabs.len(),
        );
        // The tab strip (leg 154, D162 — features.md C1's core): the
        // labels ride the strip (the active tab's label reads the live
        // document state — the bundle stays empty while the tab
        // presents; the frozen tabs read their bundles). The band-0 /
        // empty shapes are no-ops (the injection-seam posture extends).
        let labels = self.tab_labels();
        chrome::paint_tab_strip(
            &mut self.framebuffer,
            self.band_height,
            self.canvas.0,
            &labels,
            self.active_tab,
        );
        // The suggestion panel (leg 151, D159 — features.md C4's second
        // half): the open panel rides below the band while the omnibox is
        // focused (the rows + the selection ride the list state; the
        // band-0/empty-list shapes are no-ops — the injection-seam
        // posture extends).
        if self.omnibox_focused && !self.omnibox_suggestions.is_empty() {
            chrome::paint_suggestions(
                &mut self.framebuffer,
                self.band_height,
                self.canvas.0,
                &self.omnibox_suggestions,
                self.omnibox_selected,
                self.tabs.len(),
            );
        }
        // The context menu (leg 156, D164 — features.md C12's v0 shape):
        // the open menu paints last — over the suggestion panel + the
        // page (the browser shape — the menu rides over the content).
        // The closed shape is a no-op.
        if let Some(menu) = self.context_menu.as_ref() {
            chrome::paint_context_menu(&mut self.framebuffer, menu);
        }
    }

    /// The strip's labels (leg 154, D162): one per tab, left-to-right.
    /// The active tab rides the **live** ladder (the presented document's
    /// title → the base URL → the listing marker → "New Tab" — the
    /// bundle stays empty while the tab presents); the frozen tabs ride
    /// their bundles' [`Tab::label`].
    pub(crate) fn tab_labels(&self) -> Vec<String> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                if index == self.active_tab {
                    self.live_tab_label()
                } else {
                    tab.label()
                }
            })
            .collect()
    }

    /// The active tab's live label (leg 154, D162): the presented
    /// document's parse-time title → the base URL → the internal
    /// listing's name → "New Tab" (the default posture). The title
    /// rides the parse-time shape (the D137 visit-title sibling — a
    /// script-mutated title never rides).
    pub(crate) fn live_tab_label(&self) -> String {
        if let Some(title) = self
            .page
            .as_ref()
            .and_then(|page| document_title(page.document()))
        {
            return title;
        }
        if let Some(url) = self.base_url.as_ref() {
            return url.to_string();
        }
        if self.history_page {
            return "History".to_owned();
        }
        if self.bookmarks_page {
            return "Bookmarks".to_owned();
        }
        if self.downloads_page {
            return "Downloads".to_owned();
        }
        if self.settings_page {
            return "Settings".to_owned();
        }
        "New Tab".to_owned()
    }

    /// chrome band and re-presents it (upload + frame): the shared
    /// presentation tail of the scroll (D37), focus (D40), form-edit
    /// (leg 24), and resize (leg 40) seams. No-op without a built page, in
    /// fallback mode, or after degrading.
    fn present(&mut self) {
        let Some(page) = self.page.as_ref() else {
            return;
        };
        self.framebuffer = content::raster_band(
            page,
            self.scroll.offset(),
            self.canvas.0,
            self.canvas.1 + self.band_height,
            self.band_height,
            self.theme,
        );
        self.paint_chrome_controls();
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.upload(&self.framebuffer);
        }
        self.render_frame();
    }

    /// Applies one window resize (leg 40, D48; leg 148, D156): the single
    /// resize seam, called from [`Self::resumed`] (the first frame matches
    /// the window's actual size) and [`WindowEvent::Resized`]. Updates the
    /// surface and the renderer's swapchain, then — for a real content page
    /// at a non-degenerate size — re-layouts at the new width through the
    /// edit seam ([`crate::content::Page::relayout`], carrying the form
    /// values/checked/caret/focus overrides so the live state survives),
    /// re-clamps the scroll to the re-laid-out content and the new
    /// viewport — the page viewport is the surface minus the chrome band's
    /// height (D156) — and re-rasterizes at the new canvas with the band
    /// composited. A degenerate size (e.g. minimized, or a height at or
    /// below the band — the D156 posture extends the D48 guard) keeps the
    /// last frame and canvas — clicks map onto nothing (the
    /// [`hit::window_to_document`] degenerate-surface guard). The
    /// placeholder keeps its fixed sample raster (v0 stretch — it remains
    /// the D24 reference until consciously replaced). A relayout failure
    /// degrades once (D26 policy — the same content already rasterized, so
    /// a failure signals an internal inconsistency, D35): keep the last
    /// frame.
    fn apply_resize(&mut self, width: u32, height: u32) {
        // An open context menu dismisses on resize (leg 156, D164 — the
        // panel rect anchors the old surface; the resize re-renders
        // anyway).
        self.context_menu = None;
        self.surface = (width, height);
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.resize_surface(width, height);
        }
        // The suggestion capacity rides the new surface (leg 151, D159 —
        // the focused panel re-caps; the unfocused window is a no-op).
        if self.omnibox_focused {
            self.compute_omnibox_suggestions();
        }
        if width == 0
            || height == 0
            || chrome::page_region_height(height, self.band_height).is_none()
        {
            // Degenerate: present the last frame stretched as before. The
            // band-eats-the-surface shape joins the degenerate class (the
            // D156 posture extends the D48 guard).
            self.render_frame();
            return;
        }
        if let Some(page) = self.page.as_mut() {
            if width != self.canvas.0 {
                let text = TextContext {
                    font_data: SAMPLE_FONT,
                    face_index: 0,
                };
                let overrides = self.form.values();
                let caret = self
                    .focus
                    .focused()
                    .and_then(|path| self.form.caret_at(path));
                let focus = self.focus.focused().map(Vec::as_slice);
                if let Err(err) =
                    page.relayout(&overrides, self.form.checked(), caret, width, focus, &text)
                {
                    eprintln!("rowser-app: resize relayout failed ({err}); keeping the last frame");
                }
            }
            // The page viewport is the surface minus the chrome band
            // (D156): the scroll seam follows the re-laid-out content and
            // the band-shrunk viewport height (the D37 clamp re-applies).
            let viewport_height = height - self.band_height;
            self.scroll
                .resize(page.content_height(), viewport_height as f32);
            if (width, viewport_height) != self.canvas {
                self.canvas = (width, viewport_height);
                self.framebuffer = content::raster_band(
                    page,
                    self.scroll.offset(),
                    width,
                    height,
                    self.band_height,
                    self.theme,
                );
                self.paint_chrome_controls();
            }
        }
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.upload(&self.framebuffer);
        }
        self.render_frame();
    }

    /// Maps a pressed named key onto a scroll input (D37).
    fn scroll_input(key: &Key) -> Option<ScrollInput> {
        match key {
            Key::Named(NamedKey::ArrowUp) => Some(ScrollInput::Up),
            Key::Named(NamedKey::ArrowDown) => Some(ScrollInput::Down),
            Key::Named(NamedKey::PageUp) => Some(ScrollInput::PageUp),
            Key::Named(NamedKey::PageDown) => Some(ScrollInput::PageDown),
            Key::Named(NamedKey::Home) => Some(ScrollInput::Home),
            Key::Named(NamedKey::End) => Some(ScrollInput::End),
            _ => None,
        }
    }

    /// Maps a pressed key onto a form-edit input (leg 24): printable
    /// characters, Backspace/Delete, and the caret keys. `None` for keys
    /// the editing control consumes without acting on (arrows up/down and
    /// the page keys — the focused control captures them, D37 precedent:
    /// the window layer maps, the pure state machine consumes).
    fn form_key(key: &Key) -> Option<FormKey> {
        match key {
            Key::Character(text) => Some(FormKey::Character(text.to_string())),
            Key::Named(NamedKey::Backspace) => Some(FormKey::Backspace),
            Key::Named(NamedKey::Delete) => Some(FormKey::Delete),
            Key::Named(NamedKey::ArrowLeft) => Some(FormKey::ArrowLeft),
            Key::Named(NamedKey::ArrowRight) => Some(FormKey::ArrowRight),
            Key::Named(NamedKey::Home) => Some(FormKey::Home),
            Key::Named(NamedKey::End) => Some(FormKey::End),
            _ => None,
        }
    }

    /// Handles one pressed keyboard event (leg 24, leg 25, leg 56, leg 63):
    /// a focused text-editable control captures the key (form editing);
    /// Enter in a text-like input submits its enclosing form (leg 63,
    /// D71 — implicit submission); Space toggles a focused checkbox/radio;
    /// Enter/Space activate a focused `<button>` (leg 56, D64 — the
    /// keyboard shape of the D60 windowed click dispatch; a submit button
    /// submits its form after the dispatch — leg 63, D71's ordering
    /// posture — the D68/D70 dispatch-first shape); Enter activates a
    /// focused link (leg 62, D70 — the keyboard shape of the D68 windowed
    /// link navigation); otherwise `b` bookmarks the presented page (leg
    /// 133, D140 — the add affordance); otherwise the navigation keys
    /// scroll the page (D37). The focused-control checks read the laid-out
    /// tree through [`hit::run_at`], so the placeholder (no page) and plain
    /// text never capture.
    fn apply_key(&mut self, key: &Key) {
        // The open context menu rides Escape as dismiss (leg 156,
        // D164 — the menu's only keyboard vocabulary in v0; the row
        // navigation rides a refinement).
        if self.context_menu.is_some() && matches!(key, Key::Named(NamedKey::Escape)) {
            self.dismiss_context_menu();
            return;
        }
        // The omnibox captures the keyboard while focused (leg 150,
        // D158 — features.md C2's input slice): the page's key vocabulary
        // (form editing, scrolling, the bookmark key) never rides while
        // the address-bar input carries the focus.
        if self.omnibox_focused {
            self.apply_omnibox_key(key);
            return;
        }
        if self.focused_is_text_editable() {
            if matches!(key, Key::Named(NamedKey::Enter)) {
                // Leg 63 (D71): implicit submission — Enter in a text-like
                // input submits the enclosing form (the search-form shape).
                // A textarea stays inert: newline insertion is a recorded
                // editing gap (v0's form_key does not map Enter to a
                // newline), and browsers never submit a textarea on Enter.
                self.submit_focused_form();
            } else {
                self.apply_form_key(key);
            }
        } else if Self::is_space(key) && self.focused_is_toggleable() {
            // Leg 25: Space is the checkbox/radio activation key.
            if let Some(path) = self.focus.focused().cloned()
                && self.toggle_at(&path)
            {
                self.repaint();
            }
        } else if Self::is_select_move(key) && self.focused_is_select() {
            // Leg 34: the arrows step a focused select's selection.
            self.apply_select_key(key);
        } else if Self::is_activation_key(key) && self.focused_is_button() {
            // Leg 56 (D64): Enter/Space activate a focused `<button>` —
            // the keyboard shape of the windowed click dispatch (D60).
            self.dispatch_focused_button();
        } else if matches!(key, Key::Named(NamedKey::Enter)) && self.focused_is_link() {
            // Leg 62 (D70): Enter activates a focused link — the keyboard
            // shape of the D68 windowed link navigation: the link's
            // `click` dispatches first (the D60 identity path, the
            // D64/D68 ordering posture), then the href navigates. Space is
            // not a link activation key — parity: Space scrolls the page
            // on a focused link in Firefox/Chrome (recorded refinement).
            self.activate_focused_link();
        } else if Self::is_bookmark_key(key) {
            // Leg 133 (D140): the add affordance — `b` bookmarks the
            // presented page (the star-button analog in the chrome-less
            // v0; the browser's Ctrl+D/Ctrl+B combo rides a refinement —
            // the winit 0.30 seam does not expose Ctrl to the logical
            // key).
            self.bookmark_current_page();
        } else if let Some(input) = Self::scroll_input(key) {
            self.apply_scroll(input);
        }
    }

    /// Whether the pressed key is the bookmark key (leg 133, D140): the
    /// `b` character, case-insensitive — the add affordance's v0 shape.
    fn is_bookmark_key(key: &Key) -> bool {
        matches!(key, Key::Character(text) if text.eq_ignore_ascii_case("b"))
    }

    /// Bookmarks the presented page (leg 133, D140 — the add affordance):
    /// the base URL + the presented document's title ride the D139
    /// store's `add_bookmark` (the host-driven wall time — the D68
    /// posture; the title read is the D137 `document_title` shape).
    ///
    /// Fail-open gates (the D26/D79 postures — the D137 recording-site
    /// siblings): no base URL (the file/default/internal entries — no
    /// page to bookmark) reports and survives; an empty host (the opaque
    /// shape — the D56 fail-closed class; the parser rejects empty hosts,
    /// so the gate rides defensive) records nothing; an absent store
    /// (the open already reported) records nothing. A failed record
    /// reports and the window survives (the D26 posture).
    fn bookmark_current_page(&mut self) {
        let Some(url) = self.base_url.clone() else {
            eprintln!("rowser-app: nothing to bookmark — the presented page carries no URL");
            return;
        };
        if url.host.is_empty() {
            // The opaque shape carries no host (the D56 fail-closed
            // class — the parser rejects empty hosts, so this gate
            // rides defensive).
            return;
        }
        let Some(storage) = self.storage.as_ref() else {
            // The store open already reported (the D26 degrade) — the
            // bookmark records nowhere; the window survives.
            return;
        };
        let title = self
            .page
            .as_ref()
            .and_then(|page| document_title(page.document()));
        let url_text = url.to_string();
        if let Err(err) = storage.add_bookmark(&url_text, title.as_deref(), wall_now_ms()) {
            eprintln!(
                "rowser-app: the bookmark of {url_text} did not record ({err}); \
                 the window survives"
            );
        }
    }

    /// Whether the pressed key is Space (leg 25): the winit character key
    /// for `" "` — the checkbox/radio activation key.
    fn is_space(key: &Key) -> bool {
        matches!(key, Key::Character(text) if text == " ")
    }

    /// Whether the pressed key activates the focused control (leg 56,
    /// D64): Enter and Space — the `<button>` activation keys. Space rides
    /// the same character form [`Self::is_space`] reads (the D25 shape).
    fn is_activation_key(key: &Key) -> bool {
        Self::is_space(key) || matches!(key, Key::Named(NamedKey::Enter))
    }

    /// Whether the focused run is a `<button>` control (leg 56, D64): the
    /// keyboard-activation target. The identity tag is the parser's
    /// ASCII-lowercased name ([`crate::form`] controls' shape).
    fn focused_is_button(&self) -> bool {
        let Some(page) = self.page.as_ref() else {
            return false;
        };
        let Some(path) = self.focus.focused() else {
            return false;
        };
        hit::run_at(page.result(), path)
            .and_then(|run| run.identity.as_ref())
            .is_some_and(|identity| identity.tag == "button")
    }

    /// Whether the focused run is a link target (leg 62, D70): an `<a>`
    /// run whose identity carries an `href` (the D39 focusability shape —
    /// hit.rs's `is_focusable` reads the same predicate, so a focused run
    /// is a link target exactly when this holds).
    fn focused_is_link(&self) -> bool {
        let Some(page) = self.page.as_ref() else {
            return false;
        };
        let Some(path) = self.focus.focused() else {
            return false;
        };
        hit::run_at(page.result(), path)
            .and_then(|run| run.identity.as_ref())
            .is_some_and(|identity| identity.tag == "a" && identity.href.is_some())
    }

    /// Dispatches the focused button's `click` (leg 56, D64) and — leg 63
    /// (D71) — submits its form when the button is a submit button: the
    /// activation mirrors the click path (the D68/D70 ordering posture —
    /// the dispatch fires first, the default action rides after). The run's
    /// element index and the submit facts are extracted before the dispatch
    /// (the [`Self::apply_click`] owned-extraction precedent — the run's
    /// borrow ends here) and the engine resolves the index through the
    /// hydration element map (D60). Failures are reported and the window
    /// survives (the D26 degrade-style policy — the same reporting shape as
    /// the click path); no repaint — a v0 listener cannot affect pixels
    /// (D60: no realm→layout wiring yet).
    fn dispatch_focused_button(&mut self) {
        let (index, submit_facts) = {
            let Some(page) = self.page.as_ref() else {
                return;
            };
            let Some(path) = self.focus.focused() else {
                return;
            };
            let Some(run) = hit::run_at(page.result(), path) else {
                return;
            };
            let identity = run.identity.as_ref();
            (
                identity.map(|identity| identity.index),
                identity
                    .filter(|identity| submit::is_submit_button(identity))
                    .and_then(|identity| identity.form.clone()),
            )
        };
        let Some(index) = index else {
            return;
        };
        if let Some(script) = self.script.as_mut() {
            match script.dispatch_click(index) {
                Ok(true) => {}
                Ok(false) => eprintln!(
                    "rowser-app: button activation hit no realm surface at element index {index}"
                ),
                Err(err) => eprintln!("rowser-app: button activation dispatch failed ({err})"),
            }
        }
        // Leg 63 (D71): the default action — a submit button submits its
        // form after the dispatch. A `<button type="button">` carries no
        // facts: dispatch-only (the D64 semantics stand).
        if let Some(facts) = submit_facts {
            self.submit_form(&facts);
        }
    }

    /// Submits the focused control's enclosing form (leg 63, D71): the
    /// implicit-submission target — Enter in a text-like input. The form
    /// facts extract from the focused run's identity; an input outside any
    /// form (or a textarea — inert, the recorded editing gap) submits
    /// nothing (the normal case — no noise).
    fn submit_focused_form(&mut self) {
        let facts = {
            let Some(page) = self.page.as_ref() else {
                return;
            };
            let Some(path) = self.focus.focused() else {
                return;
            };
            hit::run_at(page.result(), path)
                .and_then(|run| run.identity.as_ref())
                .filter(|identity| identity.tag == "input")
                .and_then(|identity| identity.form.clone())
        };
        if let Some(facts) = facts {
            self.submit_form(&facts);
        }
    }

    /// Submits a form (leg 63, D71): collects the form's data from the
    /// laid-out tree + live form state ([`submit::collect_form_data`]),
    /// encodes it, and rides the D68 navigation surface — GET appends the
    /// encoded data as the action URL's query; POST rides it as the body
    /// (`application/x-www-form-urlencoded`). The action resolves against
    /// the base URL like a link href (the D68 posture); a form without
    /// `action` submits to the current document URL (HTML).
    ///
    /// Without a navigation surface the submission is a no-op (the D68
    /// recorded v0 state — the check comes first so a file-based page
    /// never reports resolution noise for forms it cannot submit).
    /// Failures report and present the error page over the presented
    /// page (the D151 shape — [`present_error_page`]; the window
    /// survives — the D26 posture); a successful submission rebuilds
    /// the windowed state over the fetched document (the D68
    /// `apply_navigated_result` posture — form/focus/scroll reset).
    fn submit_form(&mut self, facts: &rowser_layout::FormFacts) {
        // D138: the internal history page's forms never navigate — the
        // search/clear intercept re-renders the listing (the page is
        // internal: no fetch target, no base URL to submit to).
        if self.history_page {
            self.submit_history_form(facts);
            return;
        }
        // D140/D141/D147: the internal bookmark page's forms never
        // navigate — the search/delete/clear intercepts re-render the
        // listing (the same internal-page posture as the history
        // listing).
        if self.bookmarks_page {
            self.submit_bookmarks_form(facts);
            return;
        }
        // D144/D146: the internal download shelf's forms never navigate —
        // the search/delete/clear intercepts re-render the listing (the
        // same internal-page posture as the bookmark listing).
        if self.downloads_page {
            self.submit_downloads_form(facts);
            return;
        }
        // D160: the internal settings page's forms never navigate — the
        // set intercept re-renders the page (the same internal-page
        // posture as the listing pages).
        if self.settings_page {
            self.submit_settings_form(facts);
            return;
        }
        if self.navigation.is_none() {
            return;
        }
        // The action URL: the form's `action` resolved against the base
        // (the D68 link-resolution posture), or the current document URL
        // when the form carries no action (HTML: the form submits to its
        // own URL).
        let action_url = match facts.action.as_deref() {
            Some(action) => match self.resolve_link_url(action) {
                Some(url) => url,
                // The resolution failure is reported (resolve_link_url).
                None => return,
            },
            None => match &self.base_url {
                Some(url) => url.clone(),
                None => {
                    eprintln!(
                        "rowser-app: the page has no base URL; cannot submit a form without an action"
                    );
                    return;
                }
            },
        };
        // The form data at its current values (edits/toggles/selections
        // ride the live form state), encoded per the urlencoded serializer.
        let encoded = {
            let Some(page) = self.page.as_ref() else {
                return;
            };
            submit::encode_form_data(&submit::collect_form_data(
                &page.result().root,
                &self.form,
                facts.form_index,
            ))
        };
        // The method policy: HTML default GET; `post` rides the body; any
        // other token fail-closes (reported — v0 pins the shape out).
        let result = match facts.method.as_deref() {
            None | Some("get") => {
                let url = submit::with_form_query(action_url.clone(), &encoded);
                // The request-site context (leg 77, D85): the current
                // page is the initiator; a GET form submission is a
                // top-level safe navigation.
                let site = self.page_site(true, true);
                let Some(navigation) = self.navigation.as_mut() else {
                    return;
                };
                navigation.navigate_with_site(&url, &site)
            }
            Some("post") => {
                // A POST form submission is a top-level unsafe
                // navigation — the Lax cookie does not ride it
                // cross-site (the D85 method gate).
                let site = self.page_site(true, false);
                let Some(navigation) = self.navigation.as_mut() else {
                    return;
                };
                navigation.submit_with_site(&action_url, encoded.as_bytes(), &site)
            }
            Some(other) => {
                eprintln!(
                    "rowser-app: unsupported form method {other:?}; the form was not submitted"
                );
                return;
            }
        };
        match result {
            Ok(result) => self.apply_navigated_result(result),
            // C13 (the D151 shape): the failure becomes visible — the
            // error page presents over the old page (the browser shape);
            // the stderr report stays the host-side log.
            Err(err) => {
                eprintln!("rowser-app: form submission to {action_url} failed ({err})");
                self.present_error_page(&action_url, &err);
            }
        }
        // D80: the submission's Set-Cookie headers ride the same gate.
        self.persist_cookies();
    }

    /// Handles one form submission on the internal history listing page
    /// (D138): the search action re-renders the listing for the submitted
    /// query; the clear action clears the store and re-renders. Both
    /// re-renders preserve the presented query (D145 — the search
    /// context survives the re-render; every navigation resets it). The
    /// action token decides (the generated document's two forms carry
    /// distinct tokens — the `rowser_ui::history` constants are the single
    /// source); an unknown or missing token reports and the page survives
    /// (the D26 posture). The query value rides the laid-out form data
    /// (the seed value or the live edit — the D71 collection shape); the
    /// listing re-render resets the interaction state (the D68 posture —
    /// a re-rendered document invalidates every focus/form path).
    fn submit_history_form(&mut self, facts: &rowser_layout::FormFacts) {
        match facts.action.as_deref() {
            Some(SEARCH_FORM_ACTION) => {
                let query = self
                    .page
                    .as_ref()
                    .map(|page| {
                        submit::collect_form_data(&page.result().root, &self.form, facts.form_index)
                    })
                    .and_then(|pairs| {
                        pairs
                            .into_iter()
                            .find(|(name, _)| name == SEARCH_QUERY_FIELD)
                            .map(|(_, value)| value)
                    });
                // D145: the search rides the presented query — the
                // delete/clear re-renders preserve it (the navigation
                // resets it).
                self.presented_query = query.clone();
                self.present_history_listing(query.as_deref());
            }
            Some(CLEAR_FORM_ACTION) => {
                match self.storage.as_ref() {
                    Some(store) => {
                        if let Err(err) = store.clear_all() {
                            eprintln!(
                                "rowser-app: clearing the visit history failed ({err}); \
                                 the listing re-renders from the store's state"
                            );
                        }
                    }
                    None => {
                        eprintln!(
                            "rowser-app: the visit history carries no store (the open \
                             already reported); the listing re-renders"
                        );
                    }
                }
                // D145: the clear re-render preserves the presented
                // query (the search context survives the clear).
                let presented = self.presented_query.clone();
                self.present_history_listing(presented.as_deref());
            }
            Some(other) => eprintln!(
                "rowser-app: the history page's form carried an unknown action ({other}); \
                 the page survives"
            ),
            None => eprintln!(
                "rowser-app: the history page's form carried no action; the page survives"
            ),
        }
    }

    /// Re-presents the internal history listing page (D138): rebuilds the
    /// listing HTML (the query-aware read — the search when the query is
    /// present, the plain listing otherwise), rebuilds the page + the
    /// script surface, and resets the interaction state (the D68
    /// navigation posture — a re-rendered document invalidates every
    /// focus/form path, and the scroll returns to the top). The history
    /// realm is unbound (no origin, no cookie, no history entry — the D79
    /// rationale extends), so no writes drain before the swap. The
    /// listing carries no scripts, but the surface keeps the
    /// click-dispatch wiring uniform with every presented page. The
    /// presentation rebuilds from the store's state — a clear rides the
    /// store call above, a search the query-aware read.
    fn present_history_listing(&mut self, query: Option<&str>) {
        let html = history_listing_html(self.storage.as_ref(), query);
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let (width, height) = self.canvas;
        let page = match content::build(&html, width, &text) {
            Ok(page) => page,
            Err(err) => {
                eprintln!(
                    "rowser-app: the history listing rebuild failed ({err}); the presented \
                     page survives"
                );
                return;
            }
        };
        let scroll = ScrollState::new(page.content_height(), height as f32);
        let (script, bound_origin, cookie_host, realm_signature) = match build_script_surface(
            page.document(),
            "the history page",
            None,
            self.navigation.as_mut(),
            &mut self.storage,
            &mut self.session_storage,
        ) {
            Ok(surface) => surface,
            Err(err) => {
                eprintln!(
                    "rowser-app: the history listing's script surface failed to build \
                     ({err}); the presented page survives"
                );
                return;
            }
        };
        self.page = Some(page);
        self.script = Some(script);
        self.script_epoch = Instant::now();
        self.realm_signature = Some(realm_signature);
        self.storage_origin = bound_origin;
        self.cookie_host = cookie_host;
        self.scroll = scroll;
        self.focus = FocusState::new();
        self.form = FormState::new();
        self.present();
    }

    /// Handles one form submission on the internal bookmark listing page
    /// (D140/D141 — the D146 download-clear sibling shape; D148 — the
    /// edit surface): the search action re-renders the listing for the
    /// submitted query; the per-row delete action (the
    /// [`BOOKMARK_DELETE_FORM_ACTION`] token + `:` + the bookmark's ULID
    /// id — the hidden input does not submit, the D71 v0 limit, so the
    /// id rides the action itself) removes the row by id and re-renders;
    /// the per-row edit action (the [`BOOKMARK_EDIT_FORM_ACTION`] token +
    /// `:` + the id — the D148 edit surface) collects the form's
    /// title/url inputs at their current values (the seed or the live
    /// edit — the D71 collection shape) and updates the row (the
    /// producer-layer gates per the D139 posture — the store stays thin:
    /// an empty/blank url reports and survives (the D26 posture — a
    /// bookmark without a url is a dead row); an empty/blank title rides
    /// as `None` (the row label falls back to the url — the D140 shape));
    /// the clear action (the [`BOOKMARK_CLEAR_FORM_ACTION`] token) clears
    /// the store and re-renders (the D138 clear-form fail-open posture on
    /// both store calls). Every re-render preserves the presented query
    /// (D145 — the search context survives the re-render; every
    /// navigation resets it). The action token decides (the generated
    /// document's forms carry the `rowser_ui::bookmarks` constants — the
    /// single source); an unknown or missing token reports and the page
    /// survives (the D26 posture — the D138/D140 sibling shape). The
    /// query value rides the laid-out form data (the seed value or the
    /// live edit — the D71 collection shape).
    fn submit_bookmarks_form(&mut self, facts: &rowser_layout::FormFacts) {
        match facts.action.as_deref() {
            Some(BOOKMARK_SEARCH_FORM_ACTION) => {
                let query = self
                    .page
                    .as_ref()
                    .map(|page| {
                        submit::collect_form_data(&page.result().root, &self.form, facts.form_index)
                    })
                    .and_then(|pairs| {
                        pairs
                            .into_iter()
                            .find(|(name, _)| name == BOOKMARK_SEARCH_QUERY_FIELD)
                            .map(|(_, value)| value)
                    });
                // D145: the search rides the presented query — the
                // delete re-render preserves it (the navigation resets
                // it).
                self.presented_query = query.clone();
                self.present_bookmarks_listing(query.as_deref());
            }
            Some(BOOKMARK_CLEAR_FORM_ACTION) => {
                match self.storage.as_ref() {
                    Some(store) => {
                        if let Err(err) = store.clear_bookmarks() {
                            eprintln!(
                                "rowser-app: clearing the bookmarks failed ({err}); \
                                 the listing re-renders from the store's state"
                            );
                        }
                    }
                    None => {
                        eprintln!(
                            "rowser-app: the bookmark listing carries no store (the \
                             open already reported); the listing re-renders"
                        );
                    }
                }
                // D145: the clear re-render preserves the presented
                // query (the search context survives the clear).
                let presented = self.presented_query.clone();
                self.present_bookmarks_listing(presented.as_deref());
            }
            Some(action) => {
                if let Some(id) = action
                    .strip_prefix(BOOKMARK_EDIT_FORM_ACTION)
                    .and_then(|rest| rest.strip_prefix(':'))
                {
                    // The edit arm (D148 — the D141 delete sibling
                    // shape): the id rides the action token; the
                    // title/url ride the laid-out form data at their
                    // current values (the seed or the live edit — the
                    // D71 collection shape — the search arm's sibling).
                    if id.is_empty() {
                        eprintln!(
                            "rowser-app: the bookmark page's edit action carried no id; \
                             the page survives"
                        );
                    } else {
                        let pairs = self
                            .page
                            .as_ref()
                            .map(|page| {
                                submit::collect_form_data(
                                    &page.result().root,
                                    &self.form,
                                    facts.form_index,
                                )
                            })
                            .unwrap_or_default();
                        let field = |name: &str| {
                            pairs
                                .iter()
                                .find(|(field, _)| field == name)
                                .map(|(_, value)| value.clone())
                        };
                        // The producer-layer validation (the D139
                        // posture — the store stays thin): an
                        // empty/blank url is a dead row — report and
                        // survive (the D26 posture); the url's
                        // surrounding whitespace never rides
                        // meaningful (the tokenizer's attribute
                        // stripping is the precedent).
                        let url = field(BOOKMARK_EDIT_URL_FIELD).unwrap_or_default();
                        if url.trim().is_empty() {
                            eprintln!(
                                "rowser-app: the bookmark edit carried no url; the page \
                                 survives (the store was not written)"
                            );
                        } else {
                            // An empty/blank title rides as `None`
                            // (the row label falls back to the url —
                            // the D140 shape); the title itself rides
                            // opaque as collected (the D139 posture).
                            let title = field(BOOKMARK_EDIT_TITLE_FIELD)
                                .filter(|title| !title.trim().is_empty());
                            match self.storage.as_ref() {
                                Some(store) => {
                                    if let Err(err) =
                                        store.update_bookmark(id, url.trim(), title.as_deref())
                                    {
                                        eprintln!(
                                            "rowser-app: updating the bookmark failed ({err}); \
                                             the listing re-renders from the store's state"
                                        );
                                    }
                                }
                                None => {
                                    eprintln!(
                                        "rowser-app: the bookmark listing carries no store (the \
                                         open already reported); the listing re-renders"
                                    );
                                }
                            }
                            // D145: the edit re-render preserves the
                            // presented query (the search context
                            // survives the row edit).
                            let presented = self.presented_query.clone();
                            self.present_bookmarks_listing(presented.as_deref());
                        }
                    }
                } else if let Some(id) = action
                    .strip_prefix(BOOKMARK_DELETE_FORM_ACTION)
                    .and_then(|rest| rest.strip_prefix(':'))
                {
                    if id.is_empty() {
                        eprintln!(
                            "rowser-app: the bookmark page's delete action carried no id; \
                             the page survives"
                        );
                    } else {
                        match self.storage.as_ref() {
                            Some(store) => {
                                if let Err(err) = store.remove_bookmark(id) {
                                    eprintln!(
                                        "rowser-app: removing the bookmark failed ({err}); \
                                         the listing re-renders from the store's state"
                                    );
                                }
                            }
                            None => {
                                eprintln!(
                                    "rowser-app: the bookmark listing carries no store (the \
                                     open already reported); the listing re-renders"
                                );
                            }
                        }
                        // D145: the delete re-render preserves the
                        // presented query (the search context survives
                        // the row deletion).
                        let presented = self.presented_query.clone();
                        self.present_bookmarks_listing(presented.as_deref());
                    }
                } else {
                    eprintln!(
                        "rowser-app: the bookmark page's form carried an unknown action \
                         ({action}); the page survives"
                    );
                }
            }
            None => eprintln!(
                "rowser-app: the bookmark page's form carried no action; the page survives"
            ),
        }
    }

    /// Re-presents the internal bookmark listing page (D140): rebuilds the
    /// listing HTML (the query-aware read — the search when the query is
    /// present, the plain listing otherwise), rebuilds the page + the
    /// script surface, and resets the interaction state (the D68
    /// navigation posture — the D138 sibling shape). The bookmark realm
    /// is unbound (no origin, no cookie, no history entry — the D79
    /// rationale extends), so no writes drain before the swap. The
    /// presentation rebuilds from the store's state.
    fn present_bookmarks_listing(&mut self, query: Option<&str>) {
        let html = bookmark_listing_html(self.storage.as_ref(), query);
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let (width, height) = self.canvas;
        let page = match content::build(&html, width, &text) {
            Ok(page) => page,
            Err(err) => {
                eprintln!(
                    "rowser-app: the bookmark listing rebuild failed ({err}); the presented \
                     page survives"
                );
                return;
            }
        };
        let scroll = ScrollState::new(page.content_height(), height as f32);
        let (script, bound_origin, cookie_host, realm_signature) = match build_script_surface(
            page.document(),
            "the bookmarks page",
            None,
            self.navigation.as_mut(),
            &mut self.storage,
            &mut self.session_storage,
        ) {
            Ok(surface) => surface,
            Err(err) => {
                eprintln!(
                    "rowser-app: the bookmark listing's script surface failed to build \
                     ({err}); the presented page survives"
                );
                return;
            }
        };
        self.page = Some(page);
        self.script = Some(script);
        self.script_epoch = Instant::now();
        self.realm_signature = Some(realm_signature);
        self.storage_origin = bound_origin;
        self.cookie_host = cookie_host;
        self.scroll = scroll;
        self.focus = FocusState::new();
        self.form = FormState::new();
        self.present();
    }

    /// Handles one form submission on the internal download shelf page
    /// (D144 — the D140/D141 sibling shape; D146 — the D138
    /// history-clear sibling shape): the search action re-renders the
    /// listing for the submitted query; the per-row delete action (the
    /// [`DOWNLOAD_DELETE_FORM_ACTION`] token + `:` + the download's ULID
    /// id — the hidden input does not submit, the D71 v0 limit, so the
    /// id rides the action itself) removes the row by id and re-renders;
    /// the clear action (the [`DOWNLOAD_CLEAR_FORM_ACTION`] token)
    /// clears the store and re-renders (the D138 clear-form fail-open
    /// posture on both store calls); the per-row retry action (the
    /// [`DOWNLOAD_RETRY_FORM_ACTION`] token + `:` + the download's ULID
    /// id — the failed row's retry affordance — leg 147, features.md
    /// C6's "retry") re-drives the transfer for the row
    /// ([`Self::retry_failed_download`] — the D26 report-and-continue
    /// gates) and re-renders. Every re-render preserves the
    /// presented query (D145 — the search context survives the
    /// re-render; every navigation resets it). The action token decides
    /// (the generated document's forms carry the `rowser_ui::downloads`
    /// constants — the single source); an unknown or missing token
    /// reports and the page survives (the D26 posture — the D138/D140
    /// sibling shape). The query value rides the laid-out form data
    /// (the seed value or the live edit — the D71 collection shape).
    fn submit_downloads_form(&mut self, facts: &rowser_layout::FormFacts) {
        match facts.action.as_deref() {
            Some(DOWNLOAD_SEARCH_FORM_ACTION) => {
                let query = self
                    .page
                    .as_ref()
                    .map(|page| {
                        submit::collect_form_data(&page.result().root, &self.form, facts.form_index)
                    })
                    .and_then(|pairs| {
                        pairs
                            .into_iter()
                            .find(|(name, _)| name == DOWNLOAD_SEARCH_QUERY_FIELD)
                            .map(|(_, value)| value)
                    });
                // D145: the search rides the presented query — the
                // delete/clear re-renders preserve it (the navigation
                // resets it).
                self.presented_query = query.clone();
                self.present_downloads_listing(query.as_deref());
            }
            Some(DOWNLOAD_CLEAR_FORM_ACTION) => {
                match self.storage.as_ref() {
                    Some(store) => {
                        if let Err(err) = store.clear_downloads() {
                            eprintln!(
                                "rowser-app: clearing the download shelf failed ({err}); \
                                 the listing re-renders from the store's state"
                            );
                        }
                    }
                    None => {
                        eprintln!(
                            "rowser-app: the download listing carries no store (the \
                             open already reported); the listing re-renders"
                        );
                    }
                }
                // D145: the clear re-render preserves the presented
                // query (the search context survives the clear).
                let presented = self.presented_query.clone();
                self.present_downloads_listing(presented.as_deref());
            }
            Some(action) => {
                if let Some(id) = action
                    .strip_prefix(DOWNLOAD_DELETE_FORM_ACTION)
                    .and_then(|rest| rest.strip_prefix(':'))
                {
                    if id.is_empty() {
                        eprintln!(
                            "rowser-app: the download shelf's delete action carried no id; \
                             the page survives"
                        );
                    } else {
                        match self.storage.as_ref() {
                            Some(store) => {
                                if let Err(err) = store.remove_download(id) {
                                    eprintln!(
                                        "rowser-app: removing the download failed ({err}); \
                                         the listing re-renders from the store's state"
                                    );
                                }
                            }
                            None => {
                                eprintln!(
                                    "rowser-app: the download listing carries no store (the \
                                     open already reported); the listing re-renders"
                                );
                            }
                        }
                        // D145: the delete re-render preserves the
                        // presented query (the search context survives
                        // the row deletion).
                        let presented = self.presented_query.clone();
                        self.present_downloads_listing(presented.as_deref());
                    }
                } else if let Some(id) = action
                    .strip_prefix(DOWNLOAD_RETRY_FORM_ACTION)
                    .and_then(|rest| rest.strip_prefix(':'))
                {
                    if id.is_empty() {
                        eprintln!(
                            "rowser-app: the download shelf's retry action \
                             carried no id; the page survives"
                        );
                    } else {
                        self.retry_failed_download(id);
                        // D145: the retry re-render preserves the
                        // presented query (the search context survives
                        // the retry).
                        let presented = self.presented_query.clone();
                        self.present_downloads_listing(presented.as_deref());
                    }
                } else {
                    eprintln!(
                        "rowser-app: the download shelf's form carried an unknown action \
                         ({action}); the page survives"
                    );
                }
            }
            None => eprintln!(
                "rowser-app: the download shelf's form carried no action; the page survives"
            ),
        }
    }

    /// Re-presents the internal download shelf page (D144 — the D140
    /// sibling shape): rebuilds the listing HTML (the query-aware read —
    /// the search when the query is present, the plain listing otherwise),
    /// rebuilds the page + the script surface, and resets the interaction
    /// state (the D68 navigation posture). The shelf realm is unbound (no
    /// origin, no cookie, no history entry — the D79 rationale extends),
    /// so no writes drain before the swap. The presentation rebuilds from
    /// the store's state.
    fn present_downloads_listing(&mut self, query: Option<&str>) {
        let html = download_listing_html(self.storage.as_ref(), query);
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let (width, height) = self.canvas;
        let page = match content::build(&html, width, &text) {
            Ok(page) => page,
            Err(err) => {
                eprintln!(
                    "rowser-app: the download listing rebuild failed ({err}); the presented \
                     page survives"
                );
                return;
            }
        };
        let scroll = ScrollState::new(page.content_height(), height as f32);
        let (script, bound_origin, cookie_host, realm_signature) = match build_script_surface(
            page.document(),
            "the downloads page",
            None,
            self.navigation.as_mut(),
            &mut self.storage,
            &mut self.session_storage,
        ) {
            Ok(surface) => surface,
            Err(err) => {
                eprintln!(
                    "rowser-app: the download listing's script surface failed to build \
                     ({err}); the presented page survives"
                );
                return;
            }
        };
        self.page = Some(page);
        self.script = Some(script);
        self.script_epoch = Instant::now();
        self.realm_signature = Some(realm_signature);
        self.storage_origin = bound_origin;
        self.cookie_host = cookie_host;
        self.scroll = scroll;
        self.focus = FocusState::new();
        self.form = FormState::new();
        self.present();
    }

    /// Handles one form submission on the internal settings page
    /// (D160 — the D148 edit sibling shape): the per-row set action (the
    /// [`SET_FORM_ACTION`] token + `:` + the setting's key — the key
    /// rides the action token itself, the D141/D148 shape; the value
    /// input is visible and submits — the D71 limit is the hidden inputs
    /// only) writes the setting and re-renders the page. The value rides
    /// the laid-out form data at its current value (the seed or the live
    /// edit — the D71 collection shape — the D148 sibling; a missing
    /// pair rides as empty — the D148 `unwrap_or_default` shape). The
    /// producer-layer normalization (the D148 posture — the store stays
    /// thin): an empty/blank value clears the setting
    /// ([`Storage::remove_setting`] — the browser's clear-the-field
    /// shape; the v0 settings never carry a meaningful empty value); a
    /// non-empty value rides trimmed (the surrounding whitespace never
    /// rides meaningful — the D148 posture). The absent store reports
    /// (the D138 fail-open posture — the open already reported); a
    /// failed write reports and the page re-renders from the store's
    /// state. An empty key, an unknown, or a missing token reports and
    /// the page survives (the D26 posture — the D138/D140 sibling
    /// shape).
    fn submit_settings_form(&mut self, facts: &rowser_layout::FormFacts) {
        match facts.action.as_deref() {
            Some(action) => {
                if let Some(key) = action
                    .strip_prefix(SET_FORM_ACTION)
                    .and_then(|rest| rest.strip_prefix(':'))
                {
                    if key.is_empty() {
                        eprintln!(
                            "rowser-app: the settings page's set action carried no key; \
                             the page survives"
                        );
                    } else {
                        let value = self
                            .page
                            .as_ref()
                            .map(|page| {
                                submit::collect_form_data(
                                    &page.result().root,
                                    &self.form,
                                    facts.form_index,
                                )
                            })
                            .unwrap_or_default()
                            .into_iter()
                            .find(|(name, _)| name == SET_VALUE_FIELD)
                            .map(|(_, value)| value)
                            .unwrap_or_default();
                        let trimmed = value.trim();
                        match self.storage.as_ref() {
                            Some(store) => {
                                let result = if trimmed.is_empty() {
                                    // The empty value clears the setting
                                    // (the D148 normalization shape — the
                                    // v0 settings never carry a meaningful
                                    // empty value).
                                    store.remove_setting(key)
                                } else {
                                    store.set_setting(key, trimmed)
                                };
                                if let Err(err) = result {
                                    eprintln!(
                                        "rowser-app: writing the setting {key} failed \
                                         ({err}); the page re-renders from the store's state"
                                    );
                                }
                            }
                            None => {
                                eprintln!(
                                    "rowser-app: the settings page carries no store (the \
                                     open already reported); the page re-renders"
                                );
                            }
                        }
                        // D161: the settings consumers re-resolve after the
                        // write — the theme (the chrome band + the nav
                        // arrows) and the downloads directory (the download
                        // path) ride immediately (the browser shape — the
                        // change never waits for the next launch); the
                        // homepage + the search engine ride at their
                        // consumption sites (the bare launch + the omnibox
                        // submit). The re-apply mirrors the run's
                        // construction read (the store absent → the
                        // defaults ride — the degraded posture).
                        self.theme = read_theme(self.storage.as_ref());
                        self.downloads_dir = read_downloads_dir(self.storage.as_ref())
                            .or_else(profile_downloads_dir);
                        self.present_settings_listing();
                    }
                } else {
                    eprintln!(
                        "rowser-app: the settings page's form carried an unknown action \
                         ({action}); the page survives"
                    );
                }
            }
            None => eprintln!(
                "rowser-app: the settings page's form carried no action; the page survives"
            ),
        }
    }

    /// Re-presents the internal settings page (D160): rebuilds the page
    /// HTML (the known-keys read — the D138 sibling shape), rebuilds the
    /// page + the script surface, and resets the interaction state (the
    /// D68 navigation posture — a re-rendered document invalidates every
    /// focus/form path, and the scroll returns to the top). The settings
    /// realm is unbound (no origin, no cookie, no history entry — the
    /// D79 rationale extends), so no writes drain before the swap. The
    /// presentation rebuilds from the store's state.
    fn present_settings_listing(&mut self) {
        let html = settings_listing_html(self.storage.as_ref());
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let (width, height) = self.canvas;
        let page = match content::build(&html, width, &text) {
            Ok(page) => page,
            Err(err) => {
                eprintln!(
                    "rowser-app: the settings page rebuild failed ({err}); the presented \
                     page survives"
                );
                return;
            }
        };
        let scroll = ScrollState::new(page.content_height(), height as f32);
        let (script, bound_origin, cookie_host, realm_signature) = match build_script_surface(
            page.document(),
            "the settings page",
            None,
            self.navigation.as_mut(),
            &mut self.storage,
            &mut self.session_storage,
        ) {
            Ok(surface) => surface,
            Err(err) => {
                eprintln!(
                    "rowser-app: the settings page's script surface failed to build \
                     ({err}); the presented page survives"
                );
                return;
            }
        };
        self.page = Some(page);
        self.script = Some(script);
        self.script_epoch = Instant::now();
        self.realm_signature = Some(realm_signature);
        self.storage_origin = bound_origin;
        self.cookie_host = cookie_host;
        self.scroll = scroll;
        self.focus = FocusState::new();
        self.form = FormState::new();
        self.present();
    }

    /// Activates a focused link (leg 62, D70): the keyboard shape of the
    /// D68 windowed link navigation. The link's element index and href
    /// are extracted before any mutation (the [`Self::apply_click`]
    /// owned-extraction precedent — the run's borrow ends here); the
    /// `click` dispatches through the D60 identity path first (a page
    /// script sees the click — the D64/D68 ordering posture), then the
    /// href navigates through the shell's navigation surface. A dispatch
    /// failure is reported and the navigation still rides (the D26
    /// degrade policy — the mouse-click posture); without a navigation
    /// surface the activation is focus-only (the D68 recorded v0 state —
    /// `navigate_to_link` fail-closes there). No repaint — the focus does
    /// not move, and a successful navigation re-presents over the new
    /// document.
    fn activate_focused_link(&mut self) {
        let (index, href, download) = {
            let Some(page) = self.page.as_ref() else {
                return;
            };
            let Some(path) = self.focus.focused() else {
                return;
            };
            let Some(run) = hit::run_at(page.result(), path) else {
                return;
            };
            match run.identity.as_ref() {
                Some(identity) => (
                    Some(identity.index),
                    identity.href.clone(),
                    identity.download.clone(),
                ),
                None => (None, None, None),
            }
        };
        let Some(href) = href else {
            return;
        };
        // The click dispatches first (the D68 ordering posture); a missing
        // index is unreachable via the app path (the D64 note — a focused
        // run carries an identity), and failures are reported with the
        // window surviving.
        if let Some(index) = index
            && let Some(script) = self.script.as_mut()
        {
            match script.dispatch_click(index) {
                Ok(true) => {}
                Ok(false) => eprintln!(
                    "rowser-app: link activation hit no realm surface at element index {index}"
                ),
                Err(err) => eprintln!("rowser-app: link activation dispatch failed ({err})"),
            }
        }
        // Leg 144 (the download transfer v0): the `download` attribute
        // rides the keyboard shape too — an anchor carrying it downloads
        // instead of navigating (the same decision the click path rides).
        match download {
            Some(suggested) => self.download_link(&href, suggested),
            None => self.navigate_to_link(&href),
        }
    }

    /// Whether the pressed key steps a select's selection (leg 34): the
    /// up/down arrows. Clamped at the ends — no wrap (recorded
    /// refinement); Home/End, PageUp/PageDown, and typeahead stay
    /// recorded refinements too.
    fn is_select_move(key: &Key) -> bool {
        matches!(
            key,
            Key::Named(NamedKey::ArrowUp) | Key::Named(NamedKey::ArrowDown)
        )
    }

    /// Whether the focused run is a text-editable control (leg 24): a
    /// `<textarea>` or a text-like `<input>` ([`crate::form::is_text_editable`]).
    fn focused_is_text_editable(&self) -> bool {
        let Some(page) = self.page.as_ref() else {
            return false;
        };
        let Some(path) = self.focus.focused() else {
            return false;
        };
        hit::run_at(page.result(), path).is_some_and(crate::form::is_text_editable)
    }

    /// Whether the focused run is a toggleable control (leg 25): a
    /// checkbox/radio input ([`crate::form::is_toggleable`]).
    fn focused_is_toggleable(&self) -> bool {
        let Some(page) = self.page.as_ref() else {
            return false;
        };
        let Some(path) = self.focus.focused() else {
            return false;
        };
        hit::run_at(page.result(), path).is_some_and(crate::form::is_toggleable)
    }

    /// Whether the focused run is a select with options to navigate (leg
    /// 34): [`crate::form::is_select`] plus a non-empty option list —
    /// fail closed, an option-less select has nothing to step and its
    /// arrows fall through to the scroll.
    fn focused_is_select(&self) -> bool {
        self.focused_select_facts().is_some()
    }

    /// The focused select's navigation facts (leg 34): its option texts
    /// (cloned out of the identity before any mutation — the [`Self::
    /// toggle_at`] precedent) and the seed index of its chosen option.
    /// `None` when nothing is focused, the focused run is not a select,
    /// or the select carries no options (fail closed).
    fn focused_select_facts(&self) -> Option<(Vec<String>, usize)> {
        let page = self.page.as_ref()?;
        let path = self.focus.focused()?;
        let run = hit::run_at(page.result(), path)?;
        if !crate::form::is_select(run) {
            return None;
        }
        let identity = run.identity.as_ref()?;
        if identity.options.is_empty() {
            return None;
        }
        // A non-empty option list always carries a seed (the `selected`
        // attribute's position or the first option — the layout walk).
        let seed = identity.selected.unwrap_or(0);
        Some((identity.options.clone(), seed))
    }

    /// Applies one key to the focused select (leg 34): the event loop only
    /// calls this while an option-carrying select is focused and the key
    /// is an arrow. The step lives in [`FormState::step_select`] (clamped,
    /// no wrap); on an index change the page re-layouts with the override
    /// map ([`FormState::values`] — the selection's option text rides it,
    /// so the selection survives later re-layouts) and re-presents. A
    /// clamped step changes nothing (the D42 contract: no pixel change, no
    /// re-present). A select carries no caret (not text-editable — leg
    /// 33): the re-layout passes `None`. A relayout failure keeps the
    /// last frame (the D26 degrade policy — the same content already
    /// rasterized, so a failure signals an internal inconsistency, D35).
    fn apply_select_key(&mut self, key: &Key) {
        let Some(path) = self.focus.focused().cloned() else {
            return;
        };
        let Some((options, seed)) = self.focused_select_facts() else {
            return;
        };
        let delta = if matches!(key, Key::Named(NamedKey::ArrowDown)) {
            1
        } else {
            -1
        };
        if !self.form.step_select(&path, seed, &options, delta) {
            return; // Clamped at an end: no change, no re-present.
        }
        let overrides = self.form.values();
        let Some(page) = self.page.as_mut() else {
            return;
        };
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        if let Err(err) = page.relayout(
            &overrides,
            self.form.checked(),
            None,
            self.canvas.0,
            self.focus.focused().map(Vec::as_slice),
            &text,
        ) {
            eprintln!(
                "rowser-app: select-navigation relayout failed ({err}); keeping the last frame"
            );
            return;
        }
        self.present();
    }

    /// Applies a checkbox/radio toggle at `path` (leg 25): a checkbox
    /// flips its checked state; a radio checks itself and unchecks its
    /// same-name siblings ([`hit::radio_siblings`] — the group semantics).
    /// Returns whether any visible checked state changed — the caller
    /// re-presents only on a change (the form-edit precedent: no pixel
    /// change, no re-present). Toggling changes no geometry, so no
    /// re-layout is needed — the display-list rebuild carries it.
    fn toggle_at(&mut self, path: &RunPath) -> bool {
        // The run's identity facts, extracted before mutating the state.
        let Some(page) = self.page.as_ref() else {
            return false;
        };
        let Some(run) = hit::run_at(page.result(), path) else {
            return false;
        };
        let Some(kind) = crate::form::toggle_kind(run) else {
            return false;
        };
        let base = run.identity.as_ref().is_some_and(|id| id.checked);
        let siblings = match kind {
            ToggleKind::Radio => {
                let name = run
                    .identity
                    .as_ref()
                    .and_then(|id| id.name.clone())
                    .unwrap_or_default();
                hit::radio_siblings(page.result(), path, &name)
            }
            ToggleKind::Checkbox => Vec::new(),
        };
        let current = self.form.is_checked(path, base);
        // A radio always checks itself (re-clicking a checked radio is a
        // no-op); a checkbox flips.
        let next = matches!(kind, ToggleKind::Radio) || !current;
        let mut changed = self.form.set_checked(path, base, next);
        for (sibling, sibling_base) in siblings {
            changed |= self.form.set_checked(&sibling, sibling_base, false);
        }
        changed
    }

    /// Applies one key to the focused text-editable control (leg 24):
    /// the event loop only calls this while an editable control is
    /// focused. The edit feeds [`FormState`]; on a **value** change the
    /// page re-layouts with the edited values (box-tree text override +
    /// [`rowser_layout::layout_tree`]) and re-presents. A caret-only move
    /// changes no geometry but does change pixels (the caret glyph paints,
    /// leg 33): it re-presents without re-layout. A no-op (nothing moved)
    /// changes nothing (the D42 contract stands for the value). A
    /// relayout failure keeps the last frame (D26 degrade policy — the
    /// same content already rasterized, so a failure signals an internal
    /// inconsistency, D35).
    fn apply_form_key(&mut self, key: &Key) {
        let Some(path) = self.focus.focused().cloned() else {
            return;
        };
        let Some(base) = self.focused_run_text(&path) else {
            return;
        };
        let Some(form_key) = Self::form_key(key) else {
            return;
        };
        if !self.form.apply_key(&path, &base, &form_key) {
            // No value change: a caret-only move re-presents so the caret
            // glyph moves (leg 33); a no-op changes nothing.
            if Self::is_caret_move(&form_key) {
                self.repaint();
            }
            return;
        }
        let overrides = self.form.values();
        let caret = self.form.caret_at(&path);
        let Some(page) = self.page.as_mut() else {
            return;
        };
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        if let Err(err) = page.relayout(
            &overrides,
            self.form.checked(),
            caret,
            self.canvas.0,
            self.focus.focused().map(Vec::as_slice),
            &text,
        ) {
            eprintln!("rowser-app: form-edit relayout failed ({err}); keeping the last frame");
            return;
        }
        self.present();
    }

    /// Whether a form key moves the caret without changing the value
    /// (leg 33): the arrows and Home/End. The caret glyph paints (the
    /// display list carries it), so a caret-only move re-presents.
    fn is_caret_move(key: &FormKey) -> bool {
        matches!(
            key,
            FormKey::ArrowLeft | FormKey::ArrowRight | FormKey::Home | FormKey::End
        )
    }

    /// The focused run's current text (the edit's seed value, leg 24).
    fn focused_run_text(&self, path: &[usize]) -> Option<String> {
        let page = self.page.as_ref()?;
        hit::run_at(page.result(), path).map(|run| run.text.clone())
    }

    // The control plane's injection seams (leg 171 — D179 — the charter
    // P1 D8 nouns: input injection). Each seam rides the winit event
    // handler's pressed path exactly (the D49 thin-control-plane
    // discipline — the automation path exercises the same code a user's
    // interaction exercises): the click sets the cursor + rides the
    // button's apply arm; the key rides `apply_key` verbatim; the text
    // rides one character-event per character (the composed
    // multi-character event rides a recorded refinement).

    /// Injects one logical key event (the winit `KeyboardInput`
    /// handler's pressed path verbatim).
    pub(crate) fn inject_key(&mut self, key: &Key) {
        self.apply_key(key);
    }

    /// Injects text as one character-event per character (the typing
    /// shape — each event rides the same seam a key press rides).
    pub(crate) fn inject_text(&mut self, text: &str) {
        for character in text.chars() {
            self.apply_key(&Key::Character(character.to_string().into()));
        }
    }

    /// Injects one mouse press at the given window coordinates (the
    /// winit `CursorMoved` + `MouseInput` pressed paths merged — the
    /// cursor set + the button's apply arm; the button vocabulary is
    /// the winit handler's left/middle/right mapping).
    pub(crate) fn inject_click(&mut self, x: u64, y: u64, button: MouseButton) {
        self.cursor = Some(PhysicalPosition::new(x as f64, y as f64));
        match button {
            MouseButton::Left => self.apply_click(),
            MouseButton::Middle => self.apply_middle_click(),
            MouseButton::Right => self.apply_right_click(),
            _ => {}
        }
    }

    /// Applies one left-click (leg 21, leg 25): maps the last cursor
    /// position onto document coordinates (the surface-to-canvas stretch
    /// plus the D37 scroll offset), hit-tests the laid-out tree over the
    /// D39 fragments,
    /// focuses the hit run, and — when the hit is a checkbox/radio —
    /// toggles it. Re-presents on a focus change or a checked-state
    /// change. A no-op without a built page, a known cursor position, or
    /// a degenerate surface.
    fn apply_click(&mut self) {
        let Some(cursor) = self.cursor else {
            return;
        };
        // The open context menu intercepts the clicks (leg 156, D164 —
        // the D159 suggestion-panel shape): a click on a row rides the
        // row's action (the menu dismisses with it); a click outside the
        // menu dismisses it (the click is consumed — the page never
        // rides through an open menu); a band click dismisses the menu
        // and rides the band action (the browser shape — the tab bar
        // stays live).
        if self.context_menu.is_some() {
            if self.band_height > 0 && cursor.y < self.band_height as f64 {
                // The band click: dismiss + fall through to the band
                // branch below (the click rides the band action).
                self.context_menu = None;
            } else {
                let action = self.context_menu.as_ref().and_then(|menu| {
                    chrome::context_menu_target_at(&menu.rect, cursor.x, cursor.y)
                        .and_then(|index| menu.items.get(index).map(|item| item.action.clone()))
                });
                self.context_menu = None;
                match action {
                    Some(action) => self.apply_context_menu_action(action),
                    // The miss dismisses; the click is consumed (the
                    // page never rides — the D159 panel posture extends).
                    None => self.repaint(),
                }
                return;
            }
        }
        // D157/D158/D162: the band's consumers — the nav controls + the
        // omnibox + the tab strip. A click inside the band resolves onto
        // a nav button (back/forward — the session cursor moves + the
        // landed entry re-presents), the omnibox (the address-bar input
        // takes the keyboard), or the tab strip (a tab body switches /
        // the close zone closes / the new-tab button opens); a band click
        // outside the controls stays inert chrome (the D156 posture
        // extends) — and drops the omnibox focus (the browser shape). The
        // degenerate surface (the band-eaten resize — the D48 class)
        // keeps the band inert too (window_to_document's guard rides the
        // fall-through).
        if self.band_height > 0
            && cursor.y < self.band_height as f64
            && chrome::page_region_height(self.surface.1, self.band_height).is_some()
        {
            let tab_count = self.tabs.len();
            match chrome::band_target_at(
                cursor.x,
                cursor.y,
                self.band_height,
                self.surface.0,
                tab_count,
            ) {
                Some(chrome::ChromeTarget::Back) => {
                    self.unfocus_omnibox();
                    self.navigate_session(-1);
                }
                Some(chrome::ChromeTarget::Forward) => {
                    self.unfocus_omnibox();
                    self.navigate_session(1);
                }
                Some(chrome::ChromeTarget::Omnibox) => self.focus_omnibox(),
                // The tab strip (leg 154, D162): a tab body switches onto
                // the tab's frozen state; the close zone closes the tab;
                // the new-tab button opens a fresh one. Every strip action
                // drops the omnibox focus first (the browser shape — the
                // address bar never rides a tab action).
                Some(chrome::ChromeTarget::Tab(index)) => {
                    self.unfocus_omnibox();
                    self.switch_tab(index);
                }
                Some(chrome::ChromeTarget::CloseTab(index)) => {
                    self.unfocus_omnibox();
                    self.close_tab(index);
                }
                Some(chrome::ChromeTarget::NewTab) => {
                    self.unfocus_omnibox();
                    self.new_tab();
                }
                // The band's gap/margins: inert chrome — the click
                // unfocuses the omnibox (the browser shape: a click
                // outside the box drops the input focus).
                None => self.unfocus_omnibox(),
            }
            return;
        }
        // The open suggestion panel intercepts the page region's clicks
        // (leg 151, D159 — the browser shape: the dropdown rides over the
        // content): a click on a row navigates to the row's URL; a click
        // outside the panel drops the focus (the D158 shape — the panel
        // + the selection drop with it).
        if self.omnibox_focused
            && !self.omnibox_suggestions.is_empty()
            && let Some(index) = chrome::suggestion_target_at(
                cursor.x,
                cursor.y,
                self.band_height,
                self.surface.0,
                self.omnibox_suggestions.len(),
                self.tabs.len(),
            )
            && let Some(url) = self.omnibox_suggestions.get(index).cloned()
        {
            self.navigate_omnibox_entry(&url);
            return;
        }
        // A click on the page drops the omnibox focus (leg 150, D158 —
        // the browser shape: the address bar's input never survives a
        // click away from it).
        self.unfocus_omnibox();
        let Some((x, y)) = hit::window_to_document(
            cursor.x,
            cursor.y,
            self.surface,
            self.scroll.offset(),
            self.canvas,
            self.band_height,
        ) else {
            // The chrome band occupies the window's top rows (D156): a
            // click inside the band is chrome — outside the nav buttons
            // (or on a degenerate surface) the click is inert (no
            // document action).
            return;
        };
        // The media controls (leg 170 — the D178 interaction slice + the
        // D183 refinement): the controls' hit rides the media chrome over
        // the page region — a click on the button zone toggles play/pause,
        // a click on the progress track seeks (the realm's duration gates
        // the seek — an unknown duration fail-closes, the streaming shape),
        // and — the D183 refinement — a click on the `<video>` box's area
        // above the controls bar rides the click-to-toggle shape (the
        // browser's click-a-video posture). The controls box consumes the
        // click (the D177 paint posture — the chrome owns the box; the
        // fallback content never becomes interactive): the focus blurs
        // (the D158 click-away shape), the realm drives the posture (the
        // events drain — the D115 host shape), and the repaint rides the
        // live state. A media box without controls (or no media box) falls
        // through to the normal path; the bar's gaps ride the inert zones
        // (the D178 v0 posture stands).
        let media_hit = self
            .page
            .as_ref()
            .and_then(|page| crate::media_paint::media_box_at(&page.result().root, x, y))
            .map(|hit| {
                (
                    hit.media.index,
                    hit.media.tag == "video",
                    hit.media.controls,
                    hit.border_box,
                )
            });
        if let Some((index, is_video, true, border_box)) = media_hit {
            self.focus.click(None);
            // The realm display state shapes the hit geometry (the time
            // text's width) + the seek's duration; a realm failure
            // reports and the click rides inert (the D26 posture).
            let state = match self.script.as_mut() {
                Some(script) => match script.media_display_states() {
                    Ok(states) => states.into_iter().find(|state| state.id == index),
                    Err(err) => {
                        eprintln!(
                            "rowser-app: the media controls click could not read the display states ({err})"
                        );
                        None
                    }
                },
                None => None,
            };
            if let Some(state) = state {
                let text_w =
                    crate::media_paint::time_text_width(state.current_time, state.duration);
                match crate::media_paint::media_control_target_at(
                    border_box, is_video, true, text_w, x, y,
                ) {
                    Some(crate::media_paint::MediaControlTarget::PlayButton) => {
                        if let Some(script) = self.script.as_mut()
                            && let Err(err) = script.media_toggle_play(index)
                        {
                            eprintln!("rowser-app: the media controls toggle failed ({err})");
                        }
                    }
                    Some(crate::media_paint::MediaControlTarget::Track(fraction)) => {
                        // The duration gates the seek: an unknown/
                        // zero/non-positive duration fail-closes (the
                        // D168 streaming posture — a recorded refinement).
                        if let Some(duration) = state.duration.filter(|d| d.is_finite() && *d > 0.0)
                            && let Some(script) = self.script.as_mut()
                            && let Err(err) = script.media_seek(index, fraction * duration)
                        {
                            eprintln!("rowser-app: the media controls seek failed ({err})");
                        }
                    }
                    // The video area above the controls bar rides the
                    // click-to-toggle shape (the D183 refinement — the
                    // browser's click-a-video posture): the same toggle
                    // seam the button zone rides.
                    Some(crate::media_paint::MediaControlTarget::VideoArea) => {
                        if let Some(script) = self.script.as_mut()
                            && let Err(err) = script.media_toggle_play(index)
                        {
                            eprintln!("rowser-app: the media controls toggle failed ({err})");
                        }
                    }
                    None => {}
                }
            }
            self.repaint();
            return;
        }
        // The hit phase reads the kept tree; the mutation phase (focus,
        // toggle) follows once the hit's borrow has served its last use.
        let target = {
            let Some(page) = self.page.as_ref() else {
                return;
            };
            hit::hit_test(page.result(), x, y)
        };
        let mut changed = self.focus.click(target.as_ref());
        // Leg 25: a checkbox/radio click toggles it whether or not focus
        // changed — re-clicking the same control toggles it again.
        let toggle_path = target
            .as_ref()
            .and_then(|hit| crate::form::toggle_kind(hit.run).map(|_| hit.path.clone()));
        // Leg 52 (D60): the hit run's element identity — the parser-
        // assigned source id — extracted with the toggle path before the
        // mutation phase (the hit's borrow of the kept tree ends here; the
        // dispatch resolves through the engine's element map).
        let click_index = target
            .as_ref()
            .and_then(|hit| hit.run.identity.as_ref().map(|identity| identity.index));
        // Leg 60 (D68): the hit run's link identity — an anchor whose
        // identity carries an `href` (D39) — extracted with the toggle
        // path before the mutation phase; the navigation rides after the
        // dispatch (a page script sees the click first).
        let link_href = target.as_ref().and_then(|hit| {
            hit.run
                .identity
                .as_ref()
                .filter(|identity| identity.tag == "a")
                .and_then(|identity| identity.href.clone())
        });
        // Leg 144 (the download transfer v0): the hit run's anchor
        // `download` attribute — extracted alongside the href; an anchor
        // carrying both rides the download path instead of the
        // navigation (the default-action match below decides).
        let link_download = target.as_ref().and_then(|hit| {
            hit.run
                .identity
                .as_ref()
                .filter(|identity| identity.tag == "a")
                .and_then(|identity| identity.download.clone())
        });
        // Leg 63 (D71): the hit run's submit-button facts — a `<button>`/
        // `<input type="submit">` run's enclosing form facts — extracted
        // with the link href before the mutation phase; the submission
        // rides after the dispatch (the D68/D70 ordering posture). A
        // submit button outside any form carries no facts (dispatch-only).
        let submit_facts = target.as_ref().and_then(|hit| {
            hit.run
                .identity
                .as_ref()
                .filter(|identity| submit::is_submit_button(identity))
                .and_then(|identity| identity.form.clone())
        });
        if let Some(path) = toggle_path {
            changed |= self.toggle_at(&path);
        }
        if changed {
            self.repaint();
        }
        // Leg 52 (D60): the windowed click→dispatch wiring — the index
        // resolves onto the hydrated realm element; the click dispatches
        // there (button activation, D43). A bare-text run (no identity)
        // and a miss dispatch nothing. A dispatch failure is reported and
        // the window survives (the D26 degrade-style policy — the page
        // keeps presenting).
        if let Some(index) = click_index
            && let Some(script) = self.script.as_mut()
        {
            match script.dispatch_click(index) {
                Ok(true) => {}
                Ok(false) => {
                    eprintln!("rowser-app: click hit no realm surface at element index {index}")
                }
                Err(err) => eprintln!("rowser-app: click dispatch failed ({err})"),
            }
        }
        // Leg 60 (D68) + leg 144 (the download transfer v0): a clicked
        // link navigates — or, when the anchor carries the `download`
        // attribute, downloads (the page declares it; the suggested
        // filename rides the attribute's value). The shell's navigation
        // surface fetches the resolved href and the windowed state
        // rebuilds over the fetched document.
        if let Some(href) = link_href {
            match link_download {
                Some(suggested) => self.download_link(&href, suggested),
                None => self.navigate_to_link(&href),
            }
        }
        // Leg 63 (D71): a clicked submit button submits its form — the
        // default action rides after the dispatch (the D68/D70 ordering
        // posture). The link branch above never names a submit button
        // (the tags are disjoint), so the two defaults cannot collide.
        if let Some(facts) = submit_facts {
            self.submit_form(&facts);
        }
    }

    /// Applies one middle-click (leg 155 — features.md C1's "middle-click
    /// open"): resolves the hit run's anchor link at the cursor and
    /// opens it in a **new background tab** (the browser shape — the
    /// presented page never rides a background open; the foreground
    /// open rides a recorded refinement).
    ///
    /// The band is inert chrome for the middle button (the recorded v0
    /// posture — the band consumers ride the left button); an open
    /// suggestion panel intercepts inertly (the row navigation rides the
    /// left button — the D159 shape); a middle click on the page region
    /// drops the omnibox focus (the D158 sibling shape). A non-link hit
    /// rides no side effect (no focus/toggle/dispatch — the recorded v0
    /// posture); an anchor carrying `download` rides the download path
    /// (the D152 declaration shape). A no-op without a built page or a
    /// known cursor position (the [`Self::apply_click`] sibling guards).
    fn apply_middle_click(&mut self) {
        let Some(cursor) = self.cursor else {
            return;
        };
        // An open context menu intercepts the middle button (leg 156,
        // D164 — any click dismisses; the background open never rides
        // through an open menu).
        if self.context_menu.is_some() {
            self.dismiss_context_menu();
            return;
        }
        // The band is inert chrome for the middle button (the recorded
        // v0 posture — the band consumers ride the left button).
        if self.band_height > 0 && cursor.y < self.band_height as f64 {
            return;
        }
        // An open suggestion panel intercepts inertly (the row
        // navigation rides the left button — the D159 shape).
        if self.omnibox_focused
            && !self.omnibox_suggestions.is_empty()
            && chrome::suggestion_target_at(
                cursor.x,
                cursor.y,
                self.band_height,
                self.surface.0,
                self.omnibox_suggestions.len(),
                self.tabs.len(),
            )
            .is_some()
        {
            return;
        }
        // A middle click on the page region drops the omnibox focus
        // (the browser shape — the D158 sibling: the address bar's
        // input never survives a click away from it).
        self.unfocus_omnibox();
        let Some((x, y)) = hit::window_to_document(
            cursor.x,
            cursor.y,
            self.surface,
            self.scroll.offset(),
            self.canvas,
            self.band_height,
        ) else {
            // The chrome band occupies the window's top rows (D156):
            // a degenerate surface keeps the mapping guarded (the D48
            // class — the click stays inert).
            return;
        };
        // The hit run's anchor link facts (the D68 href + the D144
        // `download` extraction — the [`Self::apply_click`] default-
        // action shape; an anchor without an href is not a link target
        // — the D39 posture).
        let link = self.page.as_ref().and_then(|page| {
            hit::hit_test(page.result(), x, y).and_then(|hit| {
                hit.run
                    .identity
                    .as_ref()
                    .filter(|identity| identity.tag == "a")
                    .and_then(|identity| {
                        let href = identity.href.clone()?;
                        Some((href, identity.download.clone()))
                    })
            })
        });
        let Some((href, download)) = link else {
            // A non-link hit rides no side effect (the recorded v0
            // posture — the focus/toggle/dispatch ride the left button).
            return;
        };
        match download {
            Some(suggested) => self.download_link(&href, suggested),
            None => self.open_link_in_new_tab(&href),
        }
    }

    /// Handles a right-button press (leg 156, D164 — features.md C12's
    /// context menu): opens (or replaces) the context menu at the
    /// cursor — the item vocabulary rides the hit target (the link items
    /// from the hit run's anchor identity — the D68/D144 extraction
    /// shape; the page items from the active tab's session stack — the
    /// D162 per-tab shape) and the panel clamps inside the surface below
    /// the band (the [`chrome::context_menu_rect`] shape).
    ///
    /// The band is inert chrome for the right button (the recorded v0
    /// posture — the band consumers ride the left button); the open
    /// drops the omnibox focus + the suggestion panel (the browser shape
    /// — a click away from the address bar drops the input, the
    /// D158/D159 sibling). An empty vocabulary opens no menu (and
    /// dismisses an open one — the right button replaces the menu); a
    /// no-op without a known cursor position (the [`Self::apply_click`]
    /// sibling guards).
    fn apply_right_click(&mut self) {
        let Some(cursor) = self.cursor else {
            return;
        };
        // The band is inert chrome for the right button (the recorded
        // v0 posture — the band consumers ride the left button).
        if self.band_height > 0 && cursor.y < self.band_height as f64 {
            return;
        }
        // The open drops the omnibox focus + the suggestion panel (the
        // browser shape — the D158/D159 sibling).
        self.unfocus_omnibox();
        let items = self.context_menu_items();
        let rect = if items.is_empty() {
            None
        } else {
            chrome::context_menu_rect(
                cursor.x,
                cursor.y,
                self.surface.0,
                self.surface.1,
                self.band_height,
                items.len(),
            )
        };
        let Some(rect) = rect else {
            // An empty vocabulary (or a degenerate surface — the D48
            // class) opens no menu; an open menu dismisses with it (the
            // right button replaces the menu).
            if self.context_menu.take().is_some() {
                self.repaint();
            }
            return;
        };
        self.context_menu = Some(chrome::ContextMenu { items, rect });
        self.repaint();
    }

    /// Builds the context menu's item vocabulary at the cursor (leg
    /// 156, D164): the link items ride the hit run's anchor identity
    /// (the D68 href + the D144 `download` extraction — an anchor
    /// without an href is not a link target — the D39 posture), then the
    /// page items ride the active tab's session stack (the D162 per-tab
    /// shape): Back at index > 0, Reload at a non-empty stack (the
    /// menu carries actionable items only — the recorded v0 posture).
    /// An empty list opens no menu.
    fn context_menu_items(&self) -> Vec<chrome::ContextMenuItem> {
        let mut items = Vec::new();
        if let Some(cursor) = self.cursor
            && let Some((x, y)) = hit::window_to_document(
                cursor.x,
                cursor.y,
                self.surface,
                self.scroll.offset(),
                self.canvas,
                self.band_height,
            )
            && let Some(page) = self.page.as_ref()
            && let Some(hit_result) = hit::hit_test(page.result(), x, y)
            && let Some(identity) = hit_result
                .run
                .identity
                .as_ref()
                .filter(|identity| identity.tag == "a")
            && let Some(href) = identity.href.clone()
        {
            items.push(chrome::ContextMenuItem {
                label: "Open Link In New Tab".to_owned(),
                action: chrome::ContextMenuAction::OpenLinkInNewTab(href.clone()),
            });
            if let Some(suggested) = identity.download.clone() {
                items.push(chrome::ContextMenuItem {
                    label: "Save Link".to_owned(),
                    action: chrome::ContextMenuAction::SaveLink(href, suggested),
                });
            }
        }
        let tab = &self.tabs[self.active_tab];
        if !tab.session_stack.is_empty() {
            if tab.session_index > 0 {
                items.push(chrome::ContextMenuItem {
                    label: "Back".to_owned(),
                    action: chrome::ContextMenuAction::Back,
                });
            }
            items.push(chrome::ContextMenuItem {
                label: "Reload".to_owned(),
                action: chrome::ContextMenuAction::Reload,
            });
        }
        items
    }

    /// Dismisses the open context menu (leg 156, D164) — the repaint
    /// erases its rows from the frame (the navigating shapes ride their
    /// own present; this covers the dismissing shapes that present
    /// nothing).
    fn dismiss_context_menu(&mut self) {
        if self.context_menu.take().is_some() {
            self.repaint();
        }
    }

    /// Dispatches one context menu item's action (leg 156, D164): the
    /// rows ride the established surfaces — Back rides the session move
    /// (the D157 body, delta -1), Reload rides the session re-present at
    /// delta 0 (no cursor move, no visit record — the D150/D157
    /// posture; the D151 error page carries a failed reload), the link
    /// items ride the D163 background open + the D152 download
    /// declaration. The menu dismisses before the dispatch (the row's
    /// click consumed it); the trailing repaint erases the rows for the
    /// shapes that present nothing (the navigating shapes' present rides
    /// — the double raster is idempotent).
    fn apply_context_menu_action(&mut self, action: chrome::ContextMenuAction) {
        match action {
            chrome::ContextMenuAction::Back => self.navigate_session(-1),
            chrome::ContextMenuAction::Reload => self.navigate_session(0),
            chrome::ContextMenuAction::OpenLinkInNewTab(href) => self.open_link_in_new_tab(&href),
            chrome::ContextMenuAction::SaveLink(href, suggested) => {
                self.download_link(&href, suggested)
            }
        }
        self.repaint();
    }

    /// Navigates to a clicked link (leg 60, D68): resolves the href
    /// against the document's base URL, fetches through the shell's
    /// navigation surface (wall time + jar lifetime — D68), and rebuilds
    /// the windowed state over the fetched document. A failed fetch
    /// presents the error page over the presented page (the D151 shape —
    /// [`present_error_page`]).
    ///
    /// Without a navigation surface the click focuses the link and
    /// nothing else (the recorded v0 state — production injection rides
    /// the URL-entry leg together with the trust-anchors decision).
    fn navigate_to_link(&mut self, href: &str) {
        // Without a navigation surface, the click is focus-only; the
        // check comes first so a file-based page (no URL, D68) never
        // reports resolution noise for links it cannot follow.
        if self.navigation.is_none() {
            return;
        }
        let Some(url) = self.resolve_link_url(href) else {
            return;
        };
        // The request-site context (leg 77, D85): the current page is the
        // initiator; a link navigation is a top-level safe GET (the Lax
        // top-level rule — the D85 site gate).
        let site = self.page_site(true, true);
        // The surface was just checked; this re-proves the `Some` for the
        // borrow checker rather than re-deciding policy.
        let Some(navigation) = self.navigation.as_mut() else {
            return;
        };
        match navigation.navigate_with_site(&url, &site) {
            Ok(result) => self.apply_navigated_result(result),
            // C13 (the D151 shape): the failure becomes visible — the
            // error page presents over the old page (the browser shape);
            // the stderr report stays the host-side log.
            Err(err) => {
                eprintln!("rowser-app: navigation to {url} failed ({err})");
                self.present_error_page(&url, &err);
            }
        }
        // D80: the jar may have picked up Set-Cookie headers (the client
        // stores them per hop — even a failed navigation's hops count);
        // the revision gate decides whether the file writes.
        self.persist_cookies();
    }

    /// Handles a clicked or keyboard-activated download link (leg 144 —
    /// the download transfer v0): resolves the href against the base URL
    /// (the D68 shape — the fail-closed resolution rides) and drives the
    /// transfer through [`initiate_page_download`].
    ///
    /// Without a navigation surface the click is focus-only — silent (the
    /// mirror of [`navigate_to_link`]'s shape — a file-based page
    /// downloads nothing, like it navigates nothing).
    fn download_link(&mut self, href: &str, suggested: String) {
        if self.navigation.is_none() {
            return;
        }
        let Some(url) = self.resolve_link_url(href) else {
            return;
        };
        self.initiate_page_download(url, Some(suggested));
    }

    /// Drives one download transfer (leg 144 — the download transfer
    /// v0): the shell's download manager records the row, fetches the
    /// raw body, and writes it under the safe filename in the profile
    /// downloads directory (the D142 store is the record; the shelf is
    /// the surface).
    ///
    /// Fail-open gates (the D26/D140 postures): an absent store is
    /// silent (the open already reported); an absent downloads directory
    /// reports and survives (the explicit-action shape — no profile
    /// directory resolves). The transfer's outcome rides the manager's
    /// `DownloadError`: a failure reports and the window survives (the
    /// row already records Failed — the shelf shows it); success is
    /// silent (the D140 no-confirmation posture — the shelf is the
    /// surface).
    fn initiate_page_download(&mut self, url: Url, suggested: Option<String>) {
        let Some(store) = self.storage.as_ref() else {
            return;
        };
        let Some(downloads_dir) = self.downloads_dir.as_ref() else {
            eprintln!(
                "rowser-app: cannot download {url} — no downloads directory \
                 (set ROUSER_PROFILE_DIR or HOME)"
            );
            return;
        };
        let Some(client) = self.navigation.as_mut().map(Navigation::client_mut) else {
            return;
        };
        if let Err(err) = initiate_download(
            client,
            store,
            downloads_dir,
            &url,
            suggested.as_deref(),
            wall_now_ms(),
        ) {
            eprintln!("rowser-app: the download of {url} failed ({err})");
        }
    }

    /// Re-drives one failed download's transfer (leg 147 — features.md
    /// C6's "retry"): reads the row the retry action's id names, gates
    /// the re-drive on the recorded state (only a failed download
    /// retries — the browser shape: the retry is the failed download's
    /// affordance), parses the row's recorded url, and drives the
    /// shell's [`retry_download`] against the same row (the row's
    /// filename rides as the suggestion — the D154 ladder keeps the row's
    /// label stable across retries).
    ///
    /// Every blocked path reports and survives (the D26
    /// report-and-continue posture — the listing re-renders from the
    /// store's state); the transfer's outcome rides the manager's
    /// [`DownloadError`] (a failure reports and the window survives —
    /// the row already records Failed — the shelf shows it).
    fn retry_failed_download(&mut self, id: &str) {
        let Some(store) = self.storage.as_ref() else {
            eprintln!(
                "rowser-app: the download listing carries no store (the \
                 open already reported); the listing re-renders"
            );
            return;
        };
        let download = match store.download(id) {
            Ok(Some(download)) => download,
            Ok(None) => {
                eprintln!(
                    "rowser-app: the download shelf's retry action carried \
                     an unknown id ({id}); the page survives"
                );
                return;
            }
            Err(err) => {
                eprintln!(
                    "rowser-app: reading the download for retry failed ({err}); \
                     the listing re-renders from the store's state"
                );
                return;
            }
        };
        if download.state != DownloadState::Failed {
            eprintln!(
                "rowser-app: the download {id} is not in a failed state; \
                 only failed downloads retry; the page survives"
            );
            return;
        }
        let Ok(url) = Url::parse(&download.url) else {
            eprintln!(
                "rowser-app: the download {id}'s recorded url is malformed; \
                 the page survives"
            );
            return;
        };
        let Some(downloads_dir) = self.downloads_dir.as_ref() else {
            eprintln!(
                "rowser-app: cannot retry {url} — no downloads directory \
                 (set ROUSER_PROFILE_DIR or HOME)"
            );
            return;
        };
        let Some(client) = self.navigation.as_mut().map(Navigation::client_mut) else {
            eprintln!(
                "rowser-app: cannot retry {url} — the navigation surface \
                 carries the client; the page survives"
            );
            return;
        };
        if let Err(err) = retry_download(
            client,
            store,
            downloads_dir,
            id,
            &url,
            Some(&download.filename),
            wall_now_ms(),
        ) {
            eprintln!("rowser-app: the retry of {url} failed ({err})");
        }
    }

    /// Resolves a clicked link's href against the document's base URL
    /// (leg 60, D68): with a base, [`Url::resolve`] carries the absolute
    /// and relative shapes; without one, only an absolute href resolves
    /// — a relative href fail-closes (reported; the window survives).
    fn resolve_link_url(&self, href: &str) -> Option<Url> {
        match &self.base_url {
            Some(base) => match base.resolve(href) {
                Ok(url) => Some(url),
                Err(err) => {
                    eprintln!("rowser-app: cannot resolve link {href:?} against {base}: {err}");
                    None
                }
            },
            None => match Url::parse(href) {
                Ok(url) => Some(url),
                Err(_) => {
                    eprintln!(
                        "rowser-app: the page has no base URL; cannot resolve relative link {href:?}"
                    );
                    None
                }
            },
        }
    }

    /// Commits a fetched navigation result over the presented page (the
    /// shared presentation body — leg 149, D157): the page pipeline
    /// builds the new document at the current canvas width (the D48
    /// posture), the script surface re-hydrates it, and the interaction
    /// state resets — a new document invalidates every focus/form path,
    /// and the scroll returns to the top. Returns whether the navigation
    /// committed (the early-return failure arms keep the presented page —
    /// the D26 degrade policy — the new document never partially replaces
    /// the old).
    ///
    /// D165 (the crash-isolation item's v0 shape): the tab's work rides
    /// the crash-containment seam — a panicking commit is captured: the
    /// browser process survives, the tab presents the crashed-tab page
    /// (features.md C13's "crashed tab with reload"), and the crash arm
    /// returns false (the navigation never commits — the caller's
    /// session-stack push + the visit record never ride).
    ///
    /// [`Self::apply_navigated_result`] rides this for a fresh navigation
    /// (the session-stack push + the visit record follow); the session
    /// back/forward move rides it directly (no push, no record — the
    /// D150 posture: a session move is a cursor move over the recorded
    /// visits, not a new navigation).
    fn commit_navigated_result(&mut self, result: NavigationResult) -> bool {
        let crashed_url = result.final_url.clone();
        match contain_tab_work(|| self.commit_tab_work_body(result)) {
            Ok(presented) => presented,
            Err(report) => {
                eprintln!(
                    "rowser-app: the tab's work for {crashed_url} panicked ({}); \
                     the crashed-tab page presents",
                    report.message()
                );
                self.present_crashed_tab_page(&crashed_url);
                false
            }
        }
    }

    /// The commit's tab-work body (leg 157, D165 — the containment
    /// seam's work): the original commit body, unchanged — a panic
    /// inside it is the captured tab crash.
    fn commit_tab_work_body(&mut self, result: NavigationResult) -> bool {
        // D165: the crash-injection seam (the injection-seam shape — the
        // production never sets the probe; the pins drive the
        // containment's `Err` arm through it). The probe fires before
        // any mutation (the state stays clean for the crash
        // presentation's reset shape).
        if let Some(message) = self.crash_probe.take() {
            panic!("the injected tab crash: {message}");
        }
        // D100: the realm restarts per navigation — the live WebSocket
        // sessions die with it (the D94 posture; the recorded refinement:
        // no cross-navigation survival). D173: the media host state dies
        // with the realm too (the same posture extends).
        self.ws_sessions.clear();
        self.media_host.reset();
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let (width, height) = self.canvas;
        let page = match content::build(&result.html, width, &text) {
            Ok(page) => page,
            Err(err) => {
                eprintln!(
                    "rowser-app: navigation to {} fetched, but the page failed to build ({err})",
                    result.final_url
                );
                return false;
            }
        };
        // D79: the outgoing realm's queued writes drain under its origin
        // before the swap — a handler write since the last tick would
        // otherwise die with the realm. The realm goes back if the fresh
        // surface fails to build (the D26 policy — the presented page
        // stays).
        let mut outgoing = self.script.take();
        if let Some(script) = outgoing.as_mut() {
            drain_storage_writes(
                script,
                &mut self.storage,
                self.storage_origin.as_deref(),
                &mut self.session_storage,
            );
            // D84: the outgoing realm's queued cookie writes drain
            // under its host before the swap (the same pre-replacement
            // posture as storage).
            drain_cookie_writes(
                script,
                self.navigation.as_mut(),
                self.cookie_host.as_deref(),
                self.base_url.as_ref(),
                wall_now_ms(),
            );
        }
        let mut script = match JsEngine::new() {
            Ok(script) => script,
            Err(err) => {
                eprintln!(
                    "rowser-app: navigation to {} fetched, but the script surface failed to build ({err})",
                    result.final_url
                );
                self.script = outgoing;
                return false;
            }
        };
        // D79: the fresh realm's storage binding — the final URL's origin
        // preloads from the store and the per-run session map.
        let bound_origin = bind_page_storage(
            &mut script,
            Some(&result.final_url),
            &mut self.storage,
            &mut self.session_storage,
        );
        // D84: the fresh realm's cookie binding — the final URL's jar
        // visible header preloads into the realm's mirror (the D66
        // Set-Cookie ride lands in the jar before this point).
        let cookie_host = bind_page_cookies(
            &mut script,
            Some(&result.final_url),
            self.navigation.as_ref().map(Navigation::jar),
        );
        // D94: the fresh realm's history binding — the final URL seeds
        // the single entry (the realm restarts per navigation — the
        // stack does not survive the swap; recorded).
        if let Err(err) = script.bind_history(Some(&result.final_url)) {
            eprintln!(
                "rowser-app: navigation to {}, but the history binding failed ({err})",
                result.final_url
            );
            self.script = outgoing;
            return false;
        }
        // D74: the fresh realm's wall-clock origin — its virtual clock
        // restarts with the surface (the D59 page-load semantics).
        let script_epoch = Instant::now();
        if let Err(err) = script.hydrate(page.document()) {
            eprintln!(
                "rowser-app: navigation to {} fetched, but the page failed to hydrate ({err})",
                result.final_url
            );
            self.script = outgoing;
            return false;
        }
        // D83: the baseline signature — captured between hydration and the
        // page-load script pass (the surface-build order): the page-load
        // writes that follow diverge from it and the first tick's sync
        // re-lays-out the page from the realm snapshot.
        let realm_signature = match script.realm_signature() {
            Ok(signature) => signature,
            Err(err) => {
                eprintln!(
                    "rowser-app: navigation to {} fetched, but the realm baseline failed to read ({err})",
                    result.final_url
                );
                self.script = outgoing;
                return false;
            }
        };
        // D73 + D133 (G1) + D134 (G7): the page-load script step over
        // the fetched document — the new page's classic scripts execute
        // (the external src slots fetch through the navigation surface,
        // resolved against the final URL); failures report and the page
        // survives (report-and-continue); the step closes with the
        // page's `load` dispatch.
        execute_page_scripts(
            &mut script,
            page.document(),
            &result.final_url.to_string(),
            Some(&result.final_url),
            self.navigation.as_mut(),
        );
        // D79: the fresh realm's page-load storage drain.
        drain_storage_writes(
            &mut script,
            &mut self.storage,
            bound_origin.as_deref(),
            &mut self.session_storage,
        );
        // D84: the fresh realm's page-load cookie drain.
        drain_cookie_writes(
            &mut script,
            self.navigation.as_mut(),
            cookie_host.as_deref(),
            Some(&result.final_url),
            wall_now_ms(),
        );
        let content_height = page.content_height();
        // D82: the per-document CSP delivery — the response headers carry
        // the document's policies (enforce + report-only); a document
        // without the headers resets to none (a policy never outlives the
        // document that delivered it).
        let (csp, csp_report_only) = csp_policies_from_headers(&result.headers);
        self.base_url = Some(result.final_url);
        // D138: the navigation replaces the internal history listing —
        // the form intercept never rides a document-source page (the
        // listing never outlives the page that built from it).
        self.history_page = false;
        // D140: the navigation replaces the internal bookmark listing
        // (the same posture — the listing never outlives the page that
        // built from it).
        self.bookmarks_page = false;
        // D144: the navigation replaces the internal download shelf
        // (the same posture — the listing never outlives the page that
        // built from it).
        self.downloads_page = false;
        // D160: the navigation replaces the internal settings page
        // (the same posture — the page never outlives the page that
        // built from it).
        self.settings_page = false;
        // D145: the navigation resets the presented query — the
        // listing's search context never outlives the page (the same
        // posture as the listing markers above).
        self.presented_query = None;
        self.csp = csp;
        self.csp_report_only = csp_report_only;
        self.page = Some(page);
        self.script = Some(script);
        self.script_epoch = script_epoch;
        self.realm_signature = Some(realm_signature);
        self.storage_origin = bound_origin;
        self.cookie_host = cookie_host;
        self.scroll = ScrollState::new(content_height, height as f32);
        self.focus = FocusState::new();
        self.form = FormState::new();
        self.present();
        true
    }

    /// Rebuilds the windowed state over a fetched document (leg 60,
    /// D68) + records the session's navigation (leg 149, D157): the
    /// commit body presents the page, then the fresh navigation pushes
    /// the session stack (truncating the forward entries the browser
    /// shape discards — the D94 precedent) + records the visit (the
    /// D137 site). The session back/forward move rides
    /// [`Self::commit_navigated_result`] directly (no push, no record —
    /// the D150 posture).
    fn apply_navigated_result(&mut self, result: NavigationResult) {
        if !self.commit_navigated_result(result) {
            return;
        }
        // D157/D162: the fresh navigation pushes the active tab's session
        // stack — the forward entries the browser shape discards are
        // truncated first (the D94 precedent; the stack rides the tab —
        // the D162 per-tab shape). The commit above set `base_url` to the
        // final URL (a successful commit always carries one).
        if let Some(url) = self.base_url.clone() {
            let tab = &mut self.tabs[self.active_tab];
            tab.session_stack.truncate(tab.session_index + 1);
            tab.session_stack.push(url);
            tab.session_index = tab.session_stack.len() - 1;
        }
        // D137: the recording site — the presented navigation is a
        // history visit (the D136 store's first consumer). The title
        // rides the presented document's first `title` element (the
        // parse-time title — a script-mutated title is a recorded
        // refinement); the swap above moved the page into the windowed
        // state, so the read rides `self.page`.
        let visit_title = self
            .page
            .as_ref()
            .and_then(|page| document_title(page.document()));
        record_history_visit(
            self.storage.as_ref(),
            self.base_url.as_ref(),
            visit_title.as_deref(),
        );
    }

    /// Moves the session cursor and re-presents the landed entry (leg
    /// 149, D157 — features.md C3's back/forward half): the band nav
    /// buttons' action. The cursor move is the user's action — it rides
    /// even when the re-present fails (the browser shape — the error page
    /// carries the failure, the D151 posture). The re-present re-fetches
    /// the landed entry through the navigation surface (the v0 shape — no
    /// document restoration; the D94 recorded refinement — the bfcache
    /// class rides a refinement).
    ///
    /// The gates fire before any mutation: an empty stack or an
    /// out-of-range target is a silent no-op (the disabled button's shape
    /// — the D94 out-of-range posture); an absent navigation surface is
    /// the defensive gate (unreachable while the stack is non-empty —
    /// the stack only grows through navigations, which need the surface).
    fn navigate_session(&mut self, delta: i32) {
        // The stack + the cursor ride the active tab (the D162 per-tab
        // shape — features.md C3's back/forward half).
        let (stack_len, cursor) = {
            let tab = &self.tabs[self.active_tab];
            (tab.session_stack.len(), tab.session_index)
        };
        if stack_len == 0 {
            return;
        }
        let target = cursor as i64 + delta as i64;
        if target < 0 || target as usize >= stack_len {
            // Out of range: the disabled button's shape (the D94 no-op
            // posture — the browser shape).
            return;
        }
        let target = target as usize;
        let url = self.tabs[self.active_tab].session_stack[target].clone();
        self.tabs[self.active_tab].session_index = target;
        if self.navigation.is_none() {
            // Defensive gate (unreachable while the stack is non-empty):
            // the cursor moved, the page keeps presenting (the D26
            // posture).
            eprintln!(
                "rowser-app: the session move to {url} has no navigation surface; \
                 the page keeps presenting"
            );
            return;
        }
        // The request-site context (the D85 shape — the link-navigation
        // sibling): a session move is a top-level safe GET. Built before
        // the navigation borrow — the site context keys off `base_url`,
        // the gate keys off the surface.
        let site = self.page_site(true, true);
        let Some(navigation) = self.navigation.as_mut() else {
            return;
        };
        match navigation.navigate_with_site(&url, &site) {
            Ok(result) => {
                self.commit_navigated_result(result);
            }
            Err(err) => {
                eprintln!("rowser-app: the session move to {url} failed ({err})");
                self.present_error_page(&url, &err);
            }
        }
        // D80: the jar may have picked up Set-Cookie headers — the save
        // gate decides whether the file writes (the D68 sibling shape).
        self.persist_cookies();
    }

    // --- The tab actions (leg 154, D162 — features.md C1's core) -------------
    //
    // The freeze/thaw shape: switching freezes the active tab's live
    // document state into its bundle (the `mem::take` move — the realm
    // survives the switch, the page-load scripts never re-run) and thaws
    // the target tab's bundle back into the window. The session stack
    // never leaves the tab (the pushes/moves ride `tabs[active]`
    // directly). The actions gate report-and-survive (the D26 posture):
    // an out-of-range index is a no-op, a failed default-page build keeps
    // the strip put, and the strip never empties.

    /// Drains the outgoing realm's queued storage/cookie writes under
    /// their origin (the D79/D84 posture — the commit's sibling): a
    /// handler write since the last tick never dies with the realm.
    fn drain_outgoing_realm(&mut self) {
        let mut outgoing = self.script.take();
        if let Some(script) = outgoing.as_mut() {
            drain_storage_writes(
                script,
                &mut self.storage,
                self.storage_origin.as_deref(),
                &mut self.session_storage,
            );
            drain_cookie_writes(
                script,
                self.navigation.as_mut(),
                self.cookie_host.as_deref(),
                self.base_url.as_ref(),
                wall_now_ms(),
            );
        }
        self.script = outgoing;
    }

    /// Freezes the active tab's live document state into its bundle
    /// (leg 154, D162): the page, the realm, the bindings, the listing
    /// markers, the presented query, the scroll offset, and the label
    /// source ride the tab; the session stack/index never leave it.
    fn capture_active_tab(&mut self) {
        let page = self.page.take();
        let script = self.script.take();
        let script_epoch = if script.is_some() {
            Some(self.script_epoch)
        } else {
            None
        };
        let realm_signature = self.realm_signature.take();
        let base_url = self.base_url.take();
        let csp = self.csp.take();
        let csp_report_only = self.csp_report_only.take();
        let storage_origin = self.storage_origin.take();
        let cookie_host = self.cookie_host.take();
        let scroll_offset = self.scroll.offset();
        let history_page = self.history_page;
        let bookmarks_page = self.bookmarks_page;
        let downloads_page = self.downloads_page;
        let settings_page = self.settings_page;
        let presented_query = self.presented_query.take();
        // The label source: the parse-time title of the frozen page (the
        // D137 visit-title shape).
        let title = page
            .as_ref()
            .and_then(|page| document_title(page.document()));
        let tab = &mut self.tabs[self.active_tab];
        tab.page = page;
        tab.script = script;
        tab.script_epoch = script_epoch;
        tab.realm_signature = realm_signature;
        tab.base_url = base_url;
        tab.csp = csp;
        tab.csp_report_only = csp_report_only;
        tab.storage_origin = storage_origin;
        tab.cookie_host = cookie_host;
        tab.scroll_offset = scroll_offset;
        tab.history_page = history_page;
        tab.bookmarks_page = bookmarks_page;
        tab.downloads_page = downloads_page;
        tab.settings_page = settings_page;
        tab.presented_query = presented_query;
        tab.title = title;
    }

    /// Thaws the active tab's bundle back into the window (leg 154,
    /// D162): the frozen state rides back (the realm survives — the
    /// page-load scripts never re-run), the scroll restores at the
    /// frozen offset (clamped against the current canvas — the D37
    /// clamp rides), the focus/form states reset (the per-tab focus
    /// survival rides a recorded refinement), and the omnibox drops the
    /// focus (the browser shape — the address bar shows the new tab's
    /// URL at rest).
    fn load_active(&mut self) {
        self.drop_omnibox_focus();
        // The realm restarts per tab switch (the D100 posture extends —
        // the live WebSocket sessions die with the presented page; the
        // per-tab survival rides a recorded refinement). D173: the media
        // host state dies with the switch too (the same posture extends).
        self.ws_sessions.clear();
        self.media_host.reset();
        let index = self.active_tab;
        let page;
        let script;
        let script_epoch;
        let realm_signature;
        let base_url;
        let csp;
        let csp_report_only;
        let storage_origin;
        let cookie_host;
        let scroll_offset;
        let history_page;
        let bookmarks_page;
        let downloads_page;
        let settings_page;
        let presented_query;
        {
            let tab = &mut self.tabs[index];
            page = tab.page.take();
            script = tab.script.take();
            script_epoch = tab.script_epoch.take();
            realm_signature = tab.realm_signature.take();
            base_url = tab.base_url.take();
            csp = tab.csp.take();
            csp_report_only = tab.csp_report_only.take();
            storage_origin = tab.storage_origin.take();
            cookie_host = tab.cookie_host.take();
            scroll_offset = tab.scroll_offset;
            history_page = tab.history_page;
            bookmarks_page = tab.bookmarks_page;
            downloads_page = tab.downloads_page;
            settings_page = tab.settings_page;
            presented_query = tab.presented_query.take();
            // The session stack/index + the title stay in the tab.
        }
        self.page = page;
        self.script = script;
        self.script_epoch = script_epoch.unwrap_or_else(Instant::now);
        self.realm_signature = realm_signature;
        self.base_url = base_url;
        self.csp = csp;
        self.csp_report_only = csp_report_only;
        self.storage_origin = storage_origin;
        self.cookie_host = cookie_host;
        self.history_page = history_page;
        self.bookmarks_page = bookmarks_page;
        self.downloads_page = downloads_page;
        self.settings_page = settings_page;
        self.presented_query = presented_query;
        // The scroll restores at the frozen offset (the page-less
        // posture rides zero content height — the D24 shape).
        let (_, height) = self.canvas;
        let content_height = self
            .page
            .as_ref()
            .map(|page| page.content_height())
            .unwrap_or(0.0);
        let mut scroll = ScrollState::new(content_height, height as f32);
        scroll.scroll_to(scroll_offset);
        self.scroll = scroll;
        self.focus = FocusState::new();
        self.form = FormState::new();
        self.present();
    }

    /// Switches the window onto `index` (leg 154, D162 — features.md
    /// C1's switch): the tab body's action. An out-of-range index or the
    /// active tab itself is a silent no-op (the D94 out-of-range
    /// posture). The outgoing realm drains before the freeze (the
    /// D79/D84 posture).
    pub(crate) fn switch_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || index == self.active_tab {
            return;
        }
        self.drain_outgoing_realm();
        self.capture_active_tab();
        self.active_tab = index;
        self.load_active();
    }

    /// Builds a fresh tab's default page at the current canvas (leg 154,
    /// D162): the embedded start page (the D50 shape) + its script
    /// surface (the D60 posture — the windowed entry always builds one).
    /// `None` on a build failure (the caller keeps the strip put — the
    /// D26 posture: the report rides, the window survives).
    fn build_default_tab(&mut self) -> Option<Tab> {
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let (width, _) = self.canvas;
        let page = match content::build(default_page::HTML, width, &text) {
            Ok(page) => page,
            Err(err) => {
                eprintln!(
                    "rowser-app: a new tab's default page failed to build ({err}); \
                     the tab stays put"
                );
                return None;
            }
        };
        let (script, bound_origin, cookie_host, realm_signature) = match build_script_surface(
            page.document(),
            "the default page",
            None,
            self.navigation.as_mut(),
            &mut self.storage,
            &mut self.session_storage,
        ) {
            Ok(surface) => surface,
            Err(err) => {
                eprintln!(
                    "rowser-app: a new tab's default page failed to build its script \
                     surface ({err}); the tab stays put"
                );
                return None;
            }
        };
        Some(Tab {
            page: Some(page),
            script: Some(script),
            script_epoch: Some(Instant::now()),
            realm_signature: Some(realm_signature),
            storage_origin: bound_origin,
            cookie_host,
            ..Tab::empty()
        })
    }

    /// Opens a fresh tab (leg 154, D162 — features.md C1's new): the
    /// new-tab button's action. The default page builds first (the
    /// failure shape: the tab stays put — the D26 posture); the outgoing
    /// realm drains before the freeze (the D79/D84 posture); the new tab
    /// rides the default-page posture (the new-tab page riding the
    /// configured homepage is a recorded refinement).
    pub(crate) fn new_tab(&mut self) {
        let Some(tab) = self.build_default_tab() else {
            return;
        };
        self.drain_outgoing_realm();
        self.capture_active_tab();
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
        self.load_active();
    }

    /// Closes `index` (leg 154, D162 — features.md C1's close): the
    /// close zone's action. The strip never empties — closing the last
    /// tab opens a fresh one (the browser shape closes the window; the
    /// window-close shape rides a recorded refinement). An active close
    /// loads the right neighbour into the closed slot (the browser
    /// shape); a non-active close keeps the window's presented state
    /// (the strip re-renders at the next paint). The closed tab's state
    /// dies with it (restore-closed rides a recorded refinement).
    pub(crate) fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            eprintln!(
                "rowser-app: the close of tab {index} is out of range ({} tabs); \
                 ignored",
                self.tabs.len()
            );
            return;
        }
        let was_active = index == self.active_tab;
        if self.tabs.len() == 1 {
            // The strip never empties: the fresh tab replaces it (the
            // build failure keeps the close a no-op — the D26 posture).
            let Some(tab) = self.build_default_tab() else {
                return;
            };
            self.drain_outgoing_realm();
            self.tabs[index] = tab;
            self.active_tab = 0;
            self.load_active();
            return;
        }
        if was_active {
            // The outgoing realm drains before the tab dies (the
            // D79/D84 posture — the handler writes never die with it).
            self.drain_outgoing_realm();
        }
        self.tabs.remove(index);
        if was_active {
            // The right neighbour takes the closed slot (the browser
            // shape — the last tab's closure rides its left neighbour).
            self.active_tab = index.min(self.tabs.len() - 1);
            self.load_active();
        } else {
            if index < self.active_tab {
                self.active_tab -= 1;
            }
            // The strip's labels changed — the band re-renders (the
            // presented page keeps presenting).
            self.repaint();
        }
    }

    /// Opens a middle-clicked link in a **new background tab** (leg 155 —
    /// features.md C1's "middle-click open"; the browser shape — the
    /// presented page never rides a background open, the foreground open
    /// rides a recorded refinement).
    ///
    /// The href resolves against the presented page's base URL (the D68
    /// shape); the fetch rides the navigation surface under the
    /// request-site context (the D85 shape — the presented page is the
    /// initiator, a top-level safe GET); the tab's page + realm build at
    /// the current canvas (the D162 build posture).
    ///
    /// Every failure keeps the strip put (the D26 posture — the report
    /// rides, the window survives): no navigation surface is a silent
    /// no-op (the D68 shape — a file-based page never reports for links
    /// it cannot follow), a failed fetch reports, a build failure
    /// reports. No visit records: the D137 recording site is
    /// presentation-tied and a background tab presents nothing yet (the
    /// first-presentation record rides a recorded refinement).
    fn open_link_in_new_tab(&mut self, href: &str) {
        // The D68 posture: without a navigation surface the open is
        // inert; the check comes first so a file-based page (no URL,
        // D68) never reports resolution noise for links it cannot
        // follow.
        if self.navigation.is_none() {
            return;
        }
        let Some(url) = self.resolve_link_url(href) else {
            return;
        };
        // The request-site context (the D85 shape — the presented page
        // is the initiator; a middle-click open is a top-level safe
        // GET, the Lax top-level rule).
        let site = self.page_site(true, true);
        // The surface was just checked; this re-proves the `Some` for
        // the borrow checker rather than re-deciding policy.
        let Some(navigation) = self.navigation.as_mut() else {
            return;
        };
        let result = match navigation.navigate_with_site(&url, &site) {
            Ok(result) => result,
            Err(err) => {
                eprintln!(
                    "rowser-app: the middle-clicked link {url} failed to fetch ({err}); \
                     the tab stays put"
                );
                return;
            }
        };
        let Some(tab) = self.build_fetched_tab(result) else {
            return;
        };
        self.tabs.push(tab);
        // The strip re-renders at the new tab's label (the presented
        // page keeps presenting — the background shape).
        self.repaint();
    }

    /// Builds one tab's bundle from a fetched navigation result (leg
    /// 155 — the middle-click open's tab build): the page builds at the
    /// current canvas (the D162 build posture), the realm rides the
    /// document's bindings (the D79/D84/D94 shape — [`build_script_surface`]),
    /// the CSP pair rides the response headers (the D82 URL-entry shape),
    /// and the session stack seeds at the final URL (the D157 entry
    /// posture — the back button stays disabled until the tab
    /// navigates). `None` on a build failure (the caller keeps the strip
    /// put — the D26 posture).
    ///
    /// D165 (the crash-isolation item's v0 shape): the build rides the
    /// crash-containment seam — a panicking build is captured: the
    /// strip stays put (the D163 posture — the report rides the
    /// host-side log; the presented page survives).
    fn build_fetched_tab(&mut self, result: NavigationResult) -> Option<Tab> {
        let crashed_url = result.final_url.clone();
        match contain_tab_work(|| self.build_fetched_tab_body(result)) {
            Ok(tab) => tab,
            Err(report) => {
                eprintln!(
                    "rowser-app: the middle-clicked tab's work for {crashed_url} \
                     panicked ({}); the tab stays put",
                    report.message()
                );
                None
            }
        }
    }

    /// The background build's tab-work body (leg 157, D165 — the
    /// containment seam's work): the original build body, unchanged — a
    /// panic inside it is the captured tab crash.
    fn build_fetched_tab_body(&mut self, result: NavigationResult) -> Option<Tab> {
        // D165: the crash-injection seam (the injection-seam shape — the
        // production never sets the probe; the pins drive the
        // containment's `Err` arm through it).
        if let Some(message) = self.crash_probe.take() {
            panic!("the injected tab crash: {message}");
        }
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let (width, _) = self.canvas;
        let page = match content::build(&result.html, width, &text) {
            Ok(page) => page,
            Err(err) => {
                eprintln!(
                    "rowser-app: the middle-clicked link fetched, but the page failed \
                     to build ({err}); the tab stays put"
                );
                return None;
            }
        };
        let final_url = result.final_url.clone();
        let (script, bound_origin, cookie_host, realm_signature) = match build_script_surface(
            page.document(),
            "the middle-clicked tab",
            Some(&final_url),
            self.navigation.as_mut(),
            &mut self.storage,
            &mut self.session_storage,
        ) {
            Ok(surface) => surface,
            Err(err) => {
                eprintln!(
                    "rowser-app: the middle-clicked tab's script surface failed to \
                     build ({err}); the tab stays put"
                );
                return None;
            }
        };
        // D82: the fetched document's CSP delivery rides the response
        // headers (the URL-entry shape).
        let (csp, csp_report_only) = csp_policies_from_headers(&result.headers);
        let title = document_title(page.document());
        Some(Tab {
            page: Some(page),
            script: Some(script),
            script_epoch: Some(Instant::now()),
            realm_signature: Some(realm_signature),
            base_url: Some(final_url.clone()),
            csp,
            csp_report_only,
            storage_origin: bound_origin,
            cookie_host,
            title,
            // The session stack seeds at the tab's URL (the D157 entry
            // posture).
            session_stack: vec![final_url],
            session_index: 0,
            ..Tab::empty()
        })
    }

    /// Focuses the omnibox (leg 150, D158 — features.md C2's input slice):
    /// the band's address-bar input takes the keyboard. The buffer seeds
    /// at the presented page's URL (the browser shape — the user edits
    /// from the current URL; the select-all-on-focus refinement rides
    /// the list below). A second click while focused is a no-op (the
    /// caret stays at the end).
    fn focus_omnibox(&mut self) {
        if self.omnibox_focused {
            return;
        }
        self.omnibox_focused = true;
        self.omnibox_text = self
            .base_url
            .as_ref()
            .map(|url| url.to_string())
            .unwrap_or_default();
        // The panel opens with the focused buffer (leg 151, D159 — the
        // seeded URL matches the current page's rows; the browser shape).
        self.compute_omnibox_suggestions();
        self.repaint();
    }

    /// Unfocuses the omnibox (leg 150, D158): the buffer drops (the
    /// unfocused paint reads the base URL — the browser shape). A no-op
    /// while unfocused (the no-repaint posture — every page click rides
    /// it).
    fn unfocus_omnibox(&mut self) {
        if !self.omnibox_focused {
            return;
        }
        self.drop_omnibox_focus();
        self.repaint();
    }

    /// Drops the omnibox focus state without the repaint (leg 154,
    /// D162 — the tab switch's shape: the load's present rides the
    /// frame, the intermediate repaint never rides).
    fn drop_omnibox_focus(&mut self) {
        self.omnibox_focused = false;
        self.omnibox_text.clear();
        // The panel + the selection drop with the focus (leg 151, D159 —
        // the suggestions are the focused input's surface).
        self.omnibox_suggestions.clear();
        self.omnibox_selected = None;
    }

    /// Routes one key to the focused omnibox (leg 150, D158): printable
    /// text appends, Backspace pops the last character (the buffer edits
    /// recompute the suggestion panel — leg 151, D159), ArrowUp/ArrowDown
    /// move the selection, Enter navigates to the selected suggestion (or
    /// submits the buffer with no selection), Escape unfocuses. Every
    /// other key is consumed without acting (the caret-vocabulary
    /// refinement rides the list below — the page's scroll/bookmark/form
    /// keys never ride while focused).
    fn apply_omnibox_key(&mut self, key: &Key) {
        match key {
            Key::Character(text) => {
                self.omnibox_text.push_str(text);
                self.compute_omnibox_suggestions();
                self.repaint();
            }
            Key::Named(NamedKey::Backspace) => {
                self.omnibox_text.pop();
                self.compute_omnibox_suggestions();
                self.repaint();
            }
            Key::Named(NamedKey::Enter) => {
                // The selection wins (leg 151, D159): Enter navigates to
                // the selected suggestion; with no selection the D158
                // buffer submit rides.
                if let Some(index) = self.omnibox_selected
                    && let Some(url) = self.omnibox_suggestions.get(index).cloned()
                {
                    self.navigate_omnibox_entry(&url);
                } else {
                    self.submit_omnibox();
                }
            }
            Key::Named(NamedKey::ArrowDown) => self.move_omnibox_selection(1),
            Key::Named(NamedKey::ArrowUp) => self.move_omnibox_selection(-1),
            Key::Named(NamedKey::Escape) => self.unfocus_omnibox(),
            _ => {}
        }
    }

    /// Moves the omnibox selection (leg 151, D159): Down steps toward
    /// the first row (from no selection it rides the first), Up toward
    /// the last (from no selection it rides the last); both saturate at
    /// the ends. An empty list is a silent no-op (the browser shape).
    fn move_omnibox_selection(&mut self, delta: i32) {
        if self.omnibox_suggestions.is_empty() {
            return;
        }
        let last = self.omnibox_suggestions.len() - 1;
        self.omnibox_selected = match (self.omnibox_selected, delta) {
            (None, d) if d > 0 => Some(0),
            (None, _) => Some(last),
            (Some(index), d) if d > 0 => Some((index + 1).min(last)),
            (Some(index), _) => Some(index.saturating_sub(1)),
        };
        self.repaint();
    }

    /// Computes the omnibox suggestion list (leg 151, D159 — features.md
    /// C4's second half: "visited state feeds omnibox suggestions"). The
    /// focused buffer queries the bookmark store + the visit store (the
    /// D139/D136 search surfaces — the ASCII case-insensitive substring
    /// matches); the bookmarks ride first (the user's explicit intent
    /// rises to the top), then the visits, deduplicated by URL (the first
    /// occurrence wins — the bookmark's), capped by the panel capacity
    /// ([`chrome::suggestion_capacity`] — the row cap + the page-region
    /// fit). The selection resets (the new list invalidates it).
    ///
    /// Fail-open gates (the D26/D140 postures): an absent store suggests
    /// nothing silently (the store open already reported — the D140
    /// sibling); a read failure reports + the panel stays empty (the
    /// navigation surface never rides).
    fn compute_omnibox_suggestions(&mut self) {
        self.omnibox_selected = None;
        self.omnibox_suggestions.clear();
        let capacity = chrome::suggestion_capacity(self.surface.1, self.band_height);
        if capacity == 0 {
            return;
        }
        let Some(store) = self.storage.as_ref() else {
            return;
        };
        let query = self.omnibox_text.clone();
        let bookmark_urls: Vec<String> = match store.search_bookmarks(&query, capacity) {
            Ok(rows) => rows.into_iter().map(|row| row.url).collect(),
            Err(err) => {
                eprintln!(
                    "rowser-app: the omnibox suggestion read failed ({err}); \
                     the panel stays empty"
                );
                Vec::new()
            }
        };
        let visit_urls: Vec<String> = match store.search(&query, capacity) {
            Ok(rows) => rows.into_iter().map(|row| row.url).collect(),
            Err(err) => {
                eprintln!(
                    "rowser-app: the omnibox suggestion read failed ({err}); \
                     the panel stays empty"
                );
                Vec::new()
            }
        };
        let mut suggestions: Vec<String> = Vec::new();
        for url in bookmark_urls.into_iter().chain(visit_urls) {
            if suggestions.len() >= capacity {
                break;
            }
            // The empty-url gate is defensive (the recording sites write
            // parsed URLs — an empty row would paint nothing); the dedup
            // keeps the first occurrence (the bookmark's over the visit's).
            if url.is_empty() || suggestions.contains(&url) {
                continue;
            }
            suggestions.push(url);
        }
        self.omnibox_suggestions = suggestions;
    }

    /// Submits the omnibox entry (leg 150, D158 — features.md C2's URL
    /// entry): the trimmed buffer rides
    /// [`Self::navigate_omnibox_entry`] (the D159 split — the suggestion
    /// selection shares the body).
    fn submit_omnibox(&mut self) {
        let entry = self.omnibox_text.trim().to_string();
        self.navigate_omnibox_entry(&entry);
    }

    /// Navigates to an omnibox entry (leg 151, D159 — the shared body the
    /// D158 buffer submit + the suggestion selection ride): the entry
    /// navigates as a fresh top-level navigation — the link-navigation
    /// sibling's shape (the D85 top-level-safe site gate + the D80 cookie
    /// persist) + the [`Self::apply_navigated_result`] convergence (the
    /// session-stack push + the D137 visit record).
    ///
    /// Fail-open gates (the D26/D140 postures): an empty entry is a
    /// silent no-op (the browser shape — the focus stays); an absent
    /// navigation surface reports + survives (the explicit-action
    /// shape — a file/default window navigates nowhere); an unparseable
    /// entry rides the search fallback (leg 153, D161 — features.md
    /// C2's "search fallback (configurable search engine)": the
    /// [`Self::search_fallback_url`] reads the settings store's
    /// `search_engine`); the fallback's failure keeps the entry's
    /// parse report + survives (the focus stays — the user corrects;
    /// the scheme inference rides the refinement list — the D65 parser
    /// requires the scheme). A failed fetch presents the error page
    /// (the D151 shape) + unfocuses; a success unfocuses (the buffer
    /// drops — the unfocused paint reads the new base URL).
    pub(crate) fn navigate_omnibox_entry(&mut self, entry: &str) {
        if entry.is_empty() {
            return;
        }
        if self.navigation.is_none() {
            eprintln!(
                "rowser-app: the omnibox entry {entry} has no navigation surface; \
                 the window survives"
            );
            return;
        }
        let url = match Url::parse(entry) {
            Ok(url) => url,
            Err(err) => {
                // D161: the search fallback — an unparseable entry rides
                // the settings store's search engine (the gates report
                // inside the fallback; the parse report rides when the
                // fallback produces nothing).
                match self.search_fallback_url(entry) {
                    Some(url) => url,
                    None => {
                        eprintln!(
                            "rowser-app: the omnibox entry {entry} did not parse ({err}); \
                             the window survives"
                        );
                        return;
                    }
                }
            }
        };
        // The request-site context (the D85 shape — the link-navigation
        // sibling): the omnibox entry is a top-level safe GET. Built
        // before the navigation borrow.
        let site = self.page_site(true, true);
        let Some(navigation) = self.navigation.as_mut() else {
            return;
        };
        match navigation.navigate_with_site(&url, &site) {
            Ok(result) => {
                // The fresh top-level navigation: the session-stack
                // push + the visit record ride the convergence (the
                // D157 shape).
                self.apply_navigated_result(result);
                self.unfocus_omnibox();
            }
            Err(err) => {
                eprintln!("rowser-app: navigation to {url} failed ({err})");
                self.present_error_page(&url, &err);
                self.unfocus_omnibox();
            }
        }
        // D80: the jar may have picked up Set-Cookie headers — the save
        // gate decides whether the file writes (the D68 sibling shape).
        self.persist_cookies();
    }

    /// The omnibox search fallback (leg 153, D161 — features.md C2's
    /// "search fallback (configurable search engine)"): an unparseable
    /// omnibox entry rides the settings store's `search_engine` value
    /// (the OpenSearch shape — a URL template carrying
    /// [`SEARCH_TERMS_PLACEHOLDER`], replaced with the encoded query
    /// — [`encode_search_query`]). The result parses as the search
    /// navigation's target URL.
    ///
    /// Fail-open gates (the D26/D140 postures): an absent store is
    /// silent (the open already reported — the suggestions' sibling
    /// shape); a read failure reports + `None` rides; an unset setting
    /// reports (the user typed a search but the engine is not
    /// configured) + `None` rides; a template without the placeholder
    /// fails closed (the query parameter's name is never guessed) +
    /// reports; a malformed search URL reports + `None` rides. The
    /// caller keeps the entry's parse report when `None` rides.
    fn search_fallback_url(&self, query: &str) -> Option<Url> {
        let store = self.storage.as_ref()?;
        let template = match store.get_setting("search_engine") {
            Ok(Some(template)) => template,
            Ok(None) => {
                eprintln!(
                    "rowser-app: no search engine is configured; \
                     the entry rides as a parse failure"
                );
                return None;
            }
            Err(err) => {
                eprintln!(
                    "rowser-app: the search_engine settings read failed ({err}); \
                     the entry rides as a parse failure"
                );
                return None;
            }
        };
        let template = template.trim();
        if !template.contains(SEARCH_TERMS_PLACEHOLDER) {
            eprintln!(
                "rowser-app: the search_engine template {template:?} carries no \
                 {SEARCH_TERMS_PLACEHOLDER} placeholder; the entry rides as a parse \
                 failure"
            );
            return None;
        }
        let encoded = encode_search_query(query);
        let search_url = template.replace(SEARCH_TERMS_PLACEHOLDER, &encoded);
        match Url::parse(&search_url) {
            Ok(url) => Some(url),
            Err(err) => {
                eprintln!(
                    "rowser-app: the search URL {search_url:?} did not parse ({err}); \
                     the entry rides as a parse failure"
                );
                None
            }
        }
    }

    /// Presents the error page over a failed navigation (leg 143, C13 —
    /// features.md C13: the network errors, the invalid URL, the
    /// actionable messages).
    ///
    /// The browser shape rides: the error page replaces the presented
    /// page — a failed navigation never leaves the user staring at the
    /// old page (the failure becomes visible with the failed URL, the
    /// reason, and a RETRY anchor that re-attempts the absolute URL
    /// through the ordinary link-click wiring — the D68 absolute-only
    /// branch resolves it without a base). The error page is our own
    /// document (the D151 display layer builds it): it binds no URL — no
    /// storage/cookie binding, no history entry (the D50 default-page
    /// shape) — and records no visit (the D150 restore posture's sibling
    /// — an error presentation is not a navigation). The listing markers
    /// and the presented query reset (the navigation shape — the listing
    /// never outlives the failure that replaced it). The outgoing
    /// realm's queued storage/cookie writes drain under their origin
    /// before the swap (the D79/D84 posture — a handler write since the
    /// last tick survives the realm death).
    ///
    /// Report-and-continue (the D26 posture): a failed error-page build
    /// or realm build reports and keeps the presented page — the error
    /// page is a report, and the old page + the stderr report survive.
    /// Returns whether the error page presented (the caller's realm-swap
    /// bookkeeping rides it: the tick's navigation drain skips the realm
    /// sync when it did).
    fn present_error_page(&mut self, failed_url: &Url, error: &NavError) -> bool {
        self.present_internal_page(
            &rowser_ui::errors::error_page_html(&failed_url.to_string(), &error.to_string()),
            "error page",
            failed_url,
        )
    }

    /// Presents the crashed-tab page (leg 157, D165 — features.md C13's
    /// "crashed tab with reload" + the N15 crash-detection/reload-UI
    /// shape): the crash-containment seam's active-tab arm — a panicking
    /// tab's work is captured, and this page presents over the attempted
    /// URL with the RELOAD anchor (the D151 RETRY shape's sibling — the
    /// absolute URL, the D68 absolute-only branch; the recovery
    /// re-navigates through the ordinary link-click wiring).
    ///
    /// The crash presentation is not a navigation (the D150/D151
    /// posture): no visit records, no session-stack push (the caller's
    /// commit gate rides the false return), no URL binding (the D50
    /// default-page shape). The panic detail never rides the page (the
    /// D151 two-report posture — the host-side log carries it; the N15
    /// "no PII" shape).
    fn present_crashed_tab_page(&mut self, crashed_url: &Url) -> bool {
        self.present_internal_page(
            &rowser_ui::errors::crashed_tab_page_html(&crashed_url.to_string()),
            "crashed-tab page",
            crashed_url,
        )
    }

    /// The shared internal-page presentation body (leg 157, D165 — the
    /// D151 error-page body's shared shape): builds `html` at the
    /// current canvas, restarts the realm (the D94/D100 posture), drains
    /// the outgoing realm's queued writes (the D79/D84 posture), resets
    /// every navigation-shape field (the D151 posture — a half-built
    /// state from a captured crash never survives), and presents. The
    /// `label` names the page in the host-side reports (the D26
    /// degrade — a failed build keeps the presented page).
    fn present_internal_page(&mut self, html: &str, label: &str, failed_url: &Url) -> bool {
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let (width, height) = self.canvas;
        let page = match content::build(html, width, &text) {
            Ok(page) => page,
            Err(err) => {
                eprintln!(
                    "rowser-app: the {label} for {failed_url} failed to build ({err}); \
                     keeping the presented page"
                );
                return false;
            }
        };
        // The realm restarts per navigation (the D94/D100 posture): the
        // live WebSocket sessions die with the presented page. D173: the
        // media host state dies with the realm too.
        self.ws_sessions.clear();
        self.media_host.reset();
        // D79/D84: the outgoing realm's queued writes drain under their
        // origin before the swap (the apply_navigated_result posture).
        let mut outgoing = self.script.take();
        if let Some(script) = outgoing.as_mut() {
            drain_storage_writes(
                script,
                &mut self.storage,
                self.storage_origin.as_deref(),
                &mut self.session_storage,
            );
            drain_cookie_writes(
                script,
                self.navigation.as_mut(),
                self.cookie_host.as_deref(),
                self.base_url.as_ref(),
                wall_now_ms(),
            );
        }
        // The internal page's realm (the D50 default-page shape — no URL
        // binding: no storage/cookie preload, no history entry beyond
        // the empty-url seed; the page carries no scripts, so the
        // page-load script pass never rides). A realm failure restores
        // the outgoing realm and keeps the presented page (the D26
        // posture).
        let mut script = match JsEngine::new() {
            Ok(script) => script,
            Err(err) => {
                eprintln!(
                    "rowser-app: the {label} for {failed_url} could not build its script \
                     surface ({err}); keeping the presented page"
                );
                self.script = outgoing;
                return false;
            }
        };
        if let Err(err) = script.bind_history(None) {
            eprintln!(
                "rowser-app: the {label} for {failed_url} could not bind its history ({err}); \
                 keeping the presented page"
            );
            self.script = outgoing;
            return false;
        }
        if let Err(err) = script.hydrate(page.document()) {
            eprintln!(
                "rowser-app: the {label} for {failed_url} failed to hydrate ({err}); \
                 keeping the presented page"
            );
            self.script = outgoing;
            return false;
        }
        // D83: the baseline signature — captured between hydration and
        // the (scriptless) presentation, the apply_navigated_result
        // posture.
        let realm_signature = match script.realm_signature() {
            Ok(signature) => signature,
            Err(err) => {
                eprintln!(
                    "rowser-app: the {label} for {failed_url} could not read its realm \
                     baseline ({err}); keeping the presented page"
                );
                self.script = outgoing;
                return false;
            }
        };
        let content_height = page.content_height();
        // The navigation-shape resets (the apply_navigated_result
        // posture — the internal page never carries a page origin).
        self.base_url = None;
        self.history_page = false;
        self.bookmarks_page = false;
        self.downloads_page = false;
        self.settings_page = false;
        self.presented_query = None;
        self.csp = None;
        self.csp_report_only = None;
        self.page = Some(page);
        self.script = Some(script);
        self.script_epoch = Instant::now();
        self.realm_signature = Some(realm_signature);
        self.storage_origin = None;
        self.cookie_host = None;
        self.scroll = ScrollState::new(content_height, height as f32);
        self.focus = FocusState::new();
        self.form = FormState::new();
        self.present();
        true
    }

    /// Rebuilds the display list with the current focus, caret, and
    /// checked state and re-presents it (leg 25: the focus ring, the
    /// control boxes, and the toggles all live in the display list;
    /// leg 33: so does the caret glyph; leg 169, D177: the realm's media
    /// display states ride the media boxes' controls bars). Keeps the
    /// last frame on failure (the D26 degrade policy — the build-time
    /// rasterization of the same content already succeeded, so a failure
    /// signals an internal inconsistency, D35).
    fn repaint(&mut self) {
        let Some(page) = self.page.as_mut() else {
            return;
        };
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        // The caret source (leg 33): the focused control's edit state —
        // no edit, no caret.
        let caret = self
            .focus
            .focused()
            .and_then(|path| self.form.caret_at(path));
        // The media display states (leg 169, D177): the realm's read seam
        // rides the repaint; a realm failure degrades to the default
        // state (the D26 posture — the frame keeps painting).
        let media_states = match self.script.as_mut() {
            Some(script) => match script.media_display_states() {
                Ok(states) => states,
                Err(err) => {
                    eprintln!(
                        "rowser-app: the repaint could not read the media display states ({err})"
                    );
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        // The captions pairing (leg 181 — the D189 display seat): the
        // cue store's records pair with the display states through the
        // element-map id; the active caption texts ride the rebuild.
        let captions = Self::media_captions(&self.media_host, &media_states);
        if let Err(err) = page.rebuild(
            self.focus.focused().map(Vec::as_slice),
            self.form.checked(),
            caret,
            &text,
            &media_states,
            &captions,
        ) {
            eprintln!("rowser-app: repaint failed ({err}); keeping the last frame");
            return;
        }
        self.framebuffer = content::raster_band(
            page,
            self.scroll.offset(),
            self.canvas.0,
            self.canvas.1 + self.band_height,
            self.band_height,
            self.theme,
        );
        self.paint_chrome_controls();
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.upload(&self.framebuffer);
        }
        self.render_frame();
    }

    /// The active caption texts per media element id (leg 181 — the
    /// D189 display seat): the cue store's records pair with the realm
    /// display states through the media element's element-map id (the
    /// D189 pairing token); the first record (tree order) with an active
    /// cue at the element's position rides per id (the v0 selection
    /// shape — the default/srclang/kind selection rides a recorded
    /// refinement). A record whose id carries no display state skips
    /// (the honest shape — the element left the presented tree between
    /// the fetch and the repaint).
    fn media_captions(
        host: &media::MediaHostState,
        media_states: &[MediaDisplayState],
    ) -> Vec<(usize, String)> {
        let mut captions: Vec<(usize, String)> = Vec::new();
        for record in host.track_cue_records().iter().flatten() {
            if captions
                .iter()
                .any(|(caption_id, _)| *caption_id == record.media_id)
            {
                continue;
            }
            let Some(state) = media_states
                .iter()
                .find(|state| state.id == record.media_id)
            else {
                continue;
            };
            if let Some(text) =
                crate::media_paint::active_caption_text(&record.cues, state.current_time)
            {
                captions.push((record.media_id, text.to_owned()));
            }
        }
        captions
    }
}

impl ApplicationHandler for WindowApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // `resumed` also fires after a suspension resume; set up once.
        if self.window.is_some() || self.renderer.is_some() {
            return;
        }
        let window =
            match event_loop.create_window(WindowAttributes::default().with_title(WINDOW_TITLE)) {
                Ok(window) => window,
                Err(err) => {
                    self.failure = Some(WindowError::Window(err));
                    event_loop.exit();
                    return;
                }
            };
        self.window_id = Some(window.id());
        let size = window.inner_size();
        self.surface = (size.width, size.height);
        match GpuBackend::probe() {
            Err(err) => {
                // No usable GPU: keep the empty window (D4 fallback). The
                // window is untouched by the probe, so it survives. The
                // report rides stderr (the diagnostics band — the leg-174
                // stdio transport reserves stdout for the JSON-RPC
                // protocol).
                eprintln!("rowser-app: wgpu unavailable ({err}); empty-window fallback (D4)");
                self.window = Some(window);
            }
            Ok(backend) => {
                // The renderer takes ownership of the window (surface handle
                // target); a failure here consumes it and is fatal.
                match backend.attach(window) {
                    Ok(renderer) => {
                        // The report rides stderr (the diagnostics band —
                        // the leg-174 stdio transport reserves stdout for
                        // the JSON-RPC protocol).
                        eprintln!(
                            "rowser-app: wgpu rendering active (adapter: {})",
                            renderer.adapter_name()
                        );
                        self.renderer = Some(renderer);
                        // The first frame matches the window's actual size
                        // (leg 40, D48): a real content page re-lays out at
                        // the surface width; the placeholder keeps its fixed
                        // sample raster (v0 stretch).
                        self.apply_resize(size.width, size.height);
                    }
                    Err(err) => {
                        self.failure = Some(WindowError::Gpu(err));
                        event_loop.exit();
                    }
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if self.window_id != Some(window_id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                self.apply_resize(size.width, size.height);
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = Some(position);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if state == ElementState::Pressed {
                    match button {
                        MouseButton::Left => self.apply_click(),
                        // Leg 155 (features.md C1's "middle-click
                        // open"): the middle button opens a clicked
                        // link in a new background tab.
                        MouseButton::Middle => self.apply_middle_click(),
                        // Leg 156 (features.md C12's v0 shape): the
                        // right button opens (or replaces) the context
                        // menu at the cursor.
                        MouseButton::Right => self.apply_right_click(),
                        _ => {}
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed {
                    self.apply_key(&event.logical_key);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => match delta {
                // Positive delta = content moves down = viewport up (D37).
                MouseScrollDelta::LineDelta(_, y) => self.apply_scroll(ScrollInput::WheelLines(y)),
                MouseScrollDelta::PixelDelta(px) => {
                    self.apply_scroll(ScrollInput::WheelPixels(px.y as f32))
                }
            },
            WindowEvent::RedrawRequested => self.render_frame(),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // D74 + D75 + D79: the windowed event-loop tick — advance the
        // realm's virtual clock to wall time, fire due timers, drain the
        // queued fetch requests, drain the queued storage writes, and
        // drain microtasks (report-and-continue: the window survives a
        // failing tick).
        self.tick_scripts();
        // Leg 167 (D49): the control surface pumps its pending session.
        self.tick_control();
        // Leg 174 (D182): the stdio transport pumps its pending frames
        // (the standard MCP transport's window side).
        self.tick_control_stdio();
        // Leg 176 (D184): the Streamable HTTP transport pumps its
        // pending connection (the second standard MCP transport).
        self.tick_control_http();
        // Leg 168 (D49/D176): the WebDriver endpoint pumps its pending
        // connection (the sibling shape).
        self.tick_webdriver();
        // The run's exit deadline bounds the lifecycle (bounded runs):
        // past it, the loop exits.
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            event_loop.exit();
            return;
        }
        // D74: the next wake — the earliest of the exit deadline and the
        // next pending timer deadline; neither → block on events. A
        // consumed `WaitUntil` wakes only once, so re-arm every pass.
        match self.next_wake() {
            Some(at) => event_loop.set_control_flow(ControlFlow::WaitUntil(at)),
            None => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }
}

/// Run the windowed mode until the window closes, or until `exit_after`
/// elapses (bounded exit for headless/CI runs).
///
/// Resolves the page to present before the event loop starts (D36): the
/// real content of the HTML file at `html`, or the embedded default start
/// page ([`crate::default_page`], D50) when no file is given. The page is
/// built at the D24 gate canvas width, the initial scroll clamps to the
/// scrollable range (D37), and the first raster is taken at the current
/// offset.
///
/// # Errors
///
/// Returns [`WindowError::Read`] when `html` names an unreadable file and
/// [`WindowError::Content`] when the pipeline fails (font-seam layout or
/// glyph rasterization) — resolved before the event loop starts, so a bad
/// page never consumes a window (D36 fail-fast).
pub(crate) fn resolve_initial_page(
    html: Option<&Path>,
    initial_scroll: f32,
) -> Result<(Page, ScrollState, Framebuffer), WindowError> {
    let html_text = match html {
        Some(path) => Cow::Owned(fs::read_to_string(path).map_err(WindowError::Read)?),
        None => Cow::Borrowed(default_page::HTML),
    };
    build_initial_page(&html_text, initial_scroll)
}

/// Builds the initial page over `html_text` at the D24 gate canvas — the
/// shared build step behind every document source (leg 61, D69).
fn build_initial_page(
    html_text: &str,
    initial_scroll: f32,
) -> Result<(Page, ScrollState, Framebuffer), WindowError> {
    let text = TextContext {
        font_data: SAMPLE_FONT,
        face_index: 0,
    };
    let page = content::build(html_text, SAMPLE_WIDTH, &text).map_err(WindowError::Content)?;
    let mut scroll = ScrollState::new(page.content_height(), SAMPLE_HEIGHT as f32);
    scroll.scroll_to(initial_scroll);
    let framebuffer = content::raster(&page, scroll.offset(), SAMPLE_WIDTH, SAMPLE_HEIGHT);
    Ok((page, scroll, framebuffer))
}

/// The URL entry's resolved page (leg 61, D69; the D82 extension): the
/// built page, its initial scroll and framebuffer, the document's final
/// URL (the D68 base the click→navigate wiring resolves against), and
/// the document's delivered CSP policies (D82).
struct UrlPage {
    page: Page,
    scroll: ScrollState,
    framebuffer: Framebuffer,
    final_url: Url,
    csp: Option<CspPolicy>,
    csp_report_only: Option<CspPolicy>,
}

/// The URL entry (leg 61, D69): fetch the document through the navigation
/// surface and build the initial page over it. Fail-fast (the D36
/// discipline): an unfetchable or undecodable URL never consumes a window.
/// The final URL after any redirects becomes the document's base URL — the
/// anchor the D68 click→navigate wiring resolves hrefs against.
fn resolve_url_page(
    url: &Url,
    navigation: &mut Navigation,
    initial_scroll: f32,
) -> Result<UrlPage, WindowError> {
    let result = navigation.navigate(url).map_err(WindowError::Navigation)?;
    let (page, scroll, framebuffer) = build_initial_page(&result.html, initial_scroll)?;
    // D82: the document's CSP delivery rides the response headers — the
    // URL-entry path delivers the policy into the windowed state like the
    // click-navigation path does.
    let (csp, csp_report_only) = csp_policies_from_headers(&result.headers);
    Ok(UrlPage {
        page,
        scroll,
        framebuffer,
        final_url: result.final_url,
        csp,
        csp_report_only,
    })
}

/// An implicit bare-launch entry's attempt outcome (leg 142, C9 — the
/// session restore; leg 153, D161 — the homepage consumer): the fetched
/// page's resolution + the surfaces the URL entry's tuple rides (the D69
/// shape — the navigation surface, the D100 production connector, and the
/// D80 cookie file's load posture).
struct SessionRestore {
    resolved: UrlPage,
    navigation: Navigation,
    connector: Arc<SocketConnector>,
    cookie_path: Option<PathBuf>,
    saved_revision: u64,
}

/// The session-restore decision (leg 142, C9): the newest recorded visit's
/// url is the bare launch's restore candidate (the D136 visit store — the
/// recording sites' newest row is the last presented page; the listing
/// entries record no visit, so an internal listing never becomes the
/// anchor).
///
/// Fail-closed gates (the D26/D56 postures): an absent store is silent
/// (the open already reported — the listing entries' sibling shape); a
/// read failure reports and the default page presents; no recorded visit
/// is the normal first-launch shape (silent — the D80 cookie-file
/// missing-file posture's sibling); a malformed url is corrupted-profile
/// data (silent — the recording sites write parsed urls only); an empty
/// host is the defensive opaque gate (the D56 class — the parser rejects
/// empty hosts, so it never fires on producer-written rows).
fn session_restore_candidate(store: Option<&Storage>) -> Option<Url> {
    let store = store?;
    let visits = match store.visits(1) {
        Ok(visits) => visits,
        Err(err) => {
            eprintln!("rowser-app: the session read failed ({err}); the default page presents");
            return None;
        }
    };
    let Some(visit) = visits.into_iter().next() else {
        // The first-launch shape — no report (the D80 posture's sibling).
        return None;
    };
    let Ok(url) = Url::parse(&visit.url) else {
        // The defensive gate — a malformed row is corrupted-profile data
        // (the recording sites write parsed urls only).
        return None;
    };
    if url.host.is_empty() {
        // The defensive opaque gate (the D56 class — the parser rejects
        // empty hosts, so this gate never fires on producer-written rows).
        return None;
    }
    Some(url)
}

/// The session-restore attempt (leg 142, C9): the bare launch (no explicit
/// document source) restores the session's newest recorded visit through
/// the URL entry's fetch shape (the D69 surface + the D80 cookie jar + the
/// D100 production connector — [`attempt_entry_fetch`], shared with the
/// D161 homepage consumer). Any failure — no candidate, a failed fetch
/// — falls back to the default page (the D26 posture: an implicit entry
/// never fail-fasts the run; the explicit `--url` entry's fail-fast
/// posture stands). The restored presentation records no visit (the D79
/// rationale extends — a restore is a continuation of the session, not a
/// navigation; the session anchor stays the original visit's row).
///
/// The store rides the caller's read (the D161 hoisted profile store —
/// the bare launch opens it once for the restore + the homepage + the
/// construction-time settings reads).
fn restore_session_page(store: Option<&Storage>, initial_scroll: f32) -> Option<SessionRestore> {
    let url = session_restore_candidate(store)?;
    attempt_entry_fetch(&url, "the session restore", initial_scroll)
}

/// The homepage decision (leg 153, D161 — features.md C11's homepage
/// item): the settings store's `homepage` value is the bare launch's
/// new-session candidate (the restore wins when a session exists — the
/// D150 posture; the homepage rides when the session produced nothing).
///
/// Fail-closed gates (the D26/D56 postures): an absent store is silent
/// (the open already reported — the restore candidate's sibling shape);
/// a read failure reports and the default page presents; an unset
/// setting is the normal shape (silent — the default page presents);
/// a blank value never rides meaningful (the D160 write removes empty
/// values — the defensive trim gate's sibling); a malformed url reports
/// (the setting is user input — the D26 posture); an empty host is the
/// defensive opaque gate (the D56 class).
fn homepage_candidate(store: Option<&Storage>) -> Option<Url> {
    let store = store?;
    let value = match store.get_setting("homepage") {
        Ok(Some(value)) => value,
        Ok(None) => {
            // The unset shape — the normal first-run posture (silent;
            // the default page presents).
            return None;
        }
        Err(err) => {
            eprintln!(
                "rowser-app: the homepage settings read failed ({err}); \
                 the default page presents"
            );
            return None;
        }
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        // The defensive gate — the D160 write removes empty values, so
        // a blank row is corrupted-profile data (silent).
        return None;
    }
    let Ok(url) = Url::parse(trimmed) else {
        eprintln!(
            "rowser-app: the homepage setting {trimmed:?} did not parse; \
             the default page presents"
        );
        return None;
    };
    if url.host.is_empty() {
        // The defensive opaque gate (the D56 class — the parser rejects
        // empty hosts for http(s); an opaque scheme's empty host never
        // fetches as a page).
        return None;
    }
    Some(url)
}

/// The homepage attempt (leg 153, D161): the bare launch with no session
/// restore rides the settings store's homepage through the shared entry
/// fetch shape ([`attempt_entry_fetch`]). Any failure falls back to the
/// default page (the D26 posture — the implicit entry never fail-fasts
/// the run). The homepage presentation records its visit (a genuine
/// navigation — the run's recording site rides it; the restore's skip
/// posture does not extend — the homepage is not a session continuation).
fn homepage_entry(store: Option<&Storage>, initial_scroll: f32) -> Option<SessionRestore> {
    let url = homepage_candidate(store)?;
    attempt_entry_fetch(&url, "the homepage fetch", initial_scroll)
}

/// The implicit bare-launch entry's fetch attempt (leg 142, C9 — the
/// session restore; leg 153, D161 — the homepage consumer): the URL
/// entry's fetch shape (the D69 surface + the D80 cookie jar + the D100
/// production connector). `context` names the attempt in the failure
/// report (the restore vs. the homepage). A failed fetch reports and
/// returns `None` — the caller falls back to the default page (the D26
/// posture).
fn attempt_entry_fetch(url: &Url, context: &str, initial_scroll: f32) -> Option<SessionRestore> {
    // D80: the profile cookie file loads before the first fetch — the
    // same posture the URL entry rides (the attempt is a navigation
    // across the jar).
    let cookie_path = profile_cookies_path();
    let jar = load_profile_cookies(cookie_path.as_deref());
    let saved_revision = jar.revision();
    // D100: one production connector rides both the navigation surface
    // and the WebSocket drain (the URL entry's shape).
    let connector = Arc::new(SocketConnector::new(bundled_roots()));
    let mut navigation = Navigation::with_jar(connector.clone(), jar);
    match resolve_url_page(url, &mut navigation, initial_scroll) {
        Ok(resolved) => Some(SessionRestore {
            resolved,
            navigation,
            connector,
            cookie_path,
            saved_revision,
        }),
        Err(err) => {
            eprintln!(
                "rowser-app: {context} of {url} failed ({err}); \
                     the default page presents"
            );
            None
        }
    }
}

/// The page-load script step (D73; the D133 G1 external-script fetch;
/// the D134 G7 load dispatch): the presented page's classic scripts
/// execute in document order over the hydrated realm — the D72 RAWTEXT
/// inline bodies + the fetched external bodies. The fetch step resolves
/// each `src` slot against the page URL and fills its body (a failed
/// fetch leaves the slot bodyless — the pass skips it).
/// Report-and-continue (the browser posture): each failure reports with
/// its 1-based position and the page survives; the realm-level failures
/// stay fail-closed at the hydrate step (D36).
/// The pass ends with its microtask checkpoint (leg 66, D74 — the
/// D73-recorded drain policy, decided here): promise jobs the scripts
/// scheduled run before the loop's first tick. The step closes with the
/// page's `load` dispatch (the D134 G7 gap — the shape testharness.js
/// waits for): a throwing load listener reports and the page survives
/// (the same posture).
fn execute_page_scripts(
    script: &mut JsEngine,
    document: &rowser_dom::Document,
    origin: &str,
    base_url: Option<&Url>,
    navigation: Option<&mut Navigation>,
) {
    let mut slots = collect_script_slots(document);
    fetch_external_script_bodies(&mut slots, base_url, navigation, origin);
    let report = script.execute_script_slots(&slots);
    for (position, error) in report.errors.iter().enumerate() {
        eprintln!(
            "rowser-app: script {} failed at {origin} ({error})",
            position + 1
        );
    }
    if let Err(err) = script.run_jobs() {
        eprintln!("rowser-app: the page-load job checkpoint failed at {origin} ({err})");
    }
    // D134 (G7): the page-load `load` dispatch at the window — the
    // scripts are done and the page's resources are loaded (the
    // page-load model's approximation of the browser's load timing);
    // report-and-continue — a throwing listener never kills the page.
    if let Err(err) = script.dispatch_page_load() {
        eprintln!("rowser-app: the page-load load dispatch failed at {origin} ({err})");
    }
}

/// The D133 G1 external-script fetch step: each slot carrying a `src`
/// resolves it against the page URL and fetches the body through the
/// navigation client (the page-load path's synchronous fetch shape — the
/// D66 client, cookie-attached per host, the redirect policy unchanged).
/// The browser shape: a classic script load is not CORS-gated (the
/// `crossorigin` attribute is not modeled), and a fetch failure leaves
/// the slot bodyless — the pass skips it and the page survives
/// (report-and-continue; the element `error` event is a recorded
/// refinement). A page carrying no base URL or no navigation surface
/// (the file/default entries) leaves every src slot bodyless with a
/// report.
fn fetch_external_script_bodies(
    slots: &mut [ScriptSlot],
    base_url: Option<&Url>,
    mut navigation: Option<&mut Navigation>,
    origin: &str,
) {
    for slot in slots.iter_mut() {
        let Some(src) = slot.src.as_deref() else {
            continue;
        };
        let url = match base_url {
            Some(base_url) => match base_url.resolve(src) {
                Ok(url) => url,
                Err(err) => {
                    eprintln!(
                        "rowser-app: the external script {src:?} at {origin} failed to resolve \
                         against the page URL ({err}); its body never runs"
                    );
                    continue;
                }
            },
            None => {
                eprintln!(
                    "rowser-app: the external script {src:?} at {origin} cannot resolve \
                     (the page carries no base URL); its body never runs"
                );
                continue;
            }
        };
        let Some(navigation) = navigation.as_deref_mut() else {
            eprintln!(
                "rowser-app: the external script {src:?} at {origin} has no fetch path \
                 (the page carries no navigation); its body never runs"
            );
            continue;
        };
        match navigation
            .client_mut()
            .fetch(&Request::get(url), wall_now_ms())
        {
            Ok(response) => {
                slot.body = Some(String::from_utf8_lossy(&response.body).into_owned());
            }
            Err(err) => eprintln!(
                "rowser-app: the external script {src:?} at {origin} failed to fetch ({err}); \
                 its body never runs"
            ),
        }
    }
}

/// The first header value matching `name` (ASCII case-insensitive — the
/// D81 `Response::header` posture): repeated headers are not combined in
/// v0 (a recorded refinement).
fn first_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// The document's CSP delivery (leg 74, D82): the enforce policy and the
/// report-only policy from the response headers. An absent header is no
/// policy; a malformed header fails closed to no policy (reported — the
/// D26 posture: the document rides without the policy, the window
/// survives).
fn csp_policies_from_headers(
    headers: &[(String, String)],
) -> (Option<CspPolicy>, Option<CspPolicy>) {
    let deliver = |name: &str| -> Option<CspPolicy> {
        let value = first_header(headers, name)?;
        match CspPolicy::parse(value) {
            Ok(policy) => Some(policy),
            Err(err) => {
                eprintln!(
                    "rowser-app: the {name} response header is malformed ({err}); \
                     the document carries no policy from it"
                );
                None
            }
        }
    };
    (
        deliver("content-security-policy"),
        deliver("content-security-policy-report-only"),
    )
}

/// The profile directory's database file name (leg 71, D79).
const PROFILE_STORAGE_FILE: &str = "storage.sqlite3";

/// The profile cookie-file name (leg 72, D80): lives beside the storage
/// database in the profile directory.
const PROFILE_COOKIES_FILE: &str = "cookies.txt";

/// The profile downloads directory's name (leg 144 — the download
/// transfer v0): the download manager writes under
/// `<profile>/downloads`.
const PROFILE_DOWNLOADS_DIR: &str = "downloads";

/// Resolves the profile directory (D79): the `ROUSER_PROFILE_DIR`
/// override, else `$HOME/.local/share/rowser` (the XDG-style shape on
/// every tier-1 platform — platform-native directories are a recorded
/// refinement). Blank inputs are filtered; `None` when neither input
/// exists (the run proceeds without storage — the D26 degrade).
///
/// Pure (the env inputs are parameters) — the production caller reads
/// the environment ([`profile_storage_dir`]) so the resolution stays
/// unit-testable.
fn resolve_profile_dir(override_dir: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    if let Some(dir) = override_dir.map(str::trim).filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let home = home.map(str::trim).filter(|home| !home.is_empty())?;
    Some(PathBuf::from(home).join(".local/share/rowser"))
}

/// The production profile-dir resolution (D79): the environment inputs
/// of [`resolve_profile_dir`].
fn profile_storage_dir() -> Option<PathBuf> {
    resolve_profile_dir(
        std::env::var("ROUSER_PROFILE_DIR").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

/// Opens the store at `dir`, creating the directory first (`Storage::open`
/// requires the parent to exist — the D77 recorded profile-dir
/// boundary).
fn open_storage_at(dir: &Path) -> Result<Storage, String> {
    fs::create_dir_all(dir)
        .map_err(|err| format!("creating the profile directory {}: {err}", dir.display()))?;
    Storage::open(dir.join(PROFILE_STORAGE_FILE))
        .map_err(|err| format!("opening the profile store: {err}"))
}

/// Opens the profile store (D79): `None` — reported — when the directory
/// cannot be resolved or opened; the page binds without storage (the
/// D26 degrade posture: the window survives, the feature degrades).
fn open_profile_storage() -> Option<Storage> {
    let dir = match profile_storage_dir() {
        Some(dir) => dir,
        None => {
            eprintln!(
                "rowser-app: no profile directory (set ROUSER_PROFILE_DIR or HOME); \
                 the page will have no web storage"
            );
            return None;
        }
    };
    match open_storage_at(&dir) {
        Ok(storage) => Some(storage),
        Err(err) => {
            eprintln!(
                "rowser-app: the profile store failed ({err}); the page will have no web storage"
            );
            None
        }
    }
}

/// The production profile cookie-file path (D80): beside the profile
/// directory's resolution ([`profile_storage_dir`]); `None` when no
/// profile directory resolves (the run proceeds without cookie
/// persistence — the D26 degrade).
fn profile_cookies_path() -> Option<PathBuf> {
    profile_storage_dir().map(|dir| dir.join(PROFILE_COOKIES_FILE))
}

/// The production profile downloads directory (leg 144 — the download
/// transfer v0): beside the profile directory's resolution
/// ([`profile_storage_dir`]); `None` when no profile directory resolves
/// (the download gate reports + survives — the D26 posture). The
/// manager creates the directory on the first download. The settings
/// store's `downloads_dir` value overrides it when set (the D161
/// consumer — [`read_downloads_dir`]).
fn profile_downloads_dir() -> Option<PathBuf> {
    profile_storage_dir().map(|dir| dir.join(PROFILE_DOWNLOADS_DIR))
}

/// The theme settings consumer (leg 153, D161 — features.md C11's theme
/// item): decodes the settings store's `theme` value into the chrome
/// theme ([`chrome::Theme::parse`] — the D160 posture: the typed
/// consumer decodes at its wiring). The band + the nav arrows ride it
/// at every paint; the settings page's write re-resolves it immediately.
///
/// Fail-closed gates (the D26 postures): an absent store is silent (the
/// open already reported — the restore candidate's sibling shape); a
/// read failure reports and the light theme rides; an unset setting is
/// the normal shape (silent — [`chrome::Theme::default`] rides); an
/// unknown value reports and the light theme rides (the vocabulary is
/// curated — `light`/`dark`, case-insensitive).
fn read_theme(store: Option<&Storage>) -> chrome::Theme {
    let Some(store) = store else {
        return chrome::Theme::default();
    };
    match store.get_setting("theme") {
        Ok(Some(value)) => match chrome::Theme::parse(&value) {
            Some(theme) => theme,
            None => {
                eprintln!(
                    "rowser-app: the theme setting {value:?} is not in the \
                     vocabulary (light/dark); the light theme rides"
                );
                chrome::Theme::default()
            }
        },
        Ok(None) => chrome::Theme::default(),
        Err(err) => {
            eprintln!(
                "rowser-app: the theme settings read failed ({err}); \
                 the light theme rides"
            );
            chrome::Theme::default()
        }
    }
}

/// The downloads-directory settings consumer (leg 153, D161 —
/// features.md C11's downloads-directory item): the settings store's
/// `downloads_dir` value overrides the profile default when set (the
/// download path writes under it). The value rides as a path: an
/// absolute path rides as-is; a relative path fails closed (the report
/// and the profile default ride — the download destination is never
/// guessed; the browser shape rides an absolute-path picker — the
/// relative resolution rides a recorded refinement). The manager
/// creates the directory on the first download (the D152 posture — no
/// existence check at read time).
///
/// Fail-closed gates (the D26 postures): an absent store is silent (the
/// open already reported); a read failure reports and `None` rides (the
/// caller falls back to the profile default); an unset or blank setting
/// is the normal shape (silent — `None` rides).
fn read_downloads_dir(store: Option<&Storage>) -> Option<PathBuf> {
    let store = store?;
    let value = match store.get_setting("downloads_dir") {
        Ok(Some(value)) => value,
        Ok(None) => return None,
        Err(err) => {
            eprintln!(
                "rowser-app: the downloads_dir settings read failed ({err}); \
                 the profile downloads directory rides"
            );
            return None;
        }
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        // The defensive gate — the D160 write removes empty values, so
        // a blank row is corrupted-profile data (silent; the profile
        // default rides).
        return None;
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        Some(path)
    } else {
        eprintln!(
            "rowser-app: the downloads_dir setting {trimmed:?} is not an \
             absolute path; the profile downloads directory rides (the \
             download destination is never guessed)"
        );
        None
    }
}

/// Loads the profile cookie jar (D80): `None` path — reported — an empty
/// jar (no profile directory; the run survives without cookie
/// persistence); a missing file is the normal first-run shape (empty
/// jar, no report); a foreign or malformed file reports and degrades to
/// an empty jar (the D26 posture — the sites re-set the cookies).
fn load_profile_cookies(path: Option<&Path>) -> CookieJar {
    let Some(path) = path else {
        eprintln!(
            "rowser-app: no profile directory (set ROUSER_PROFILE_DIR or HOME); \
             cookies will not persist"
        );
        return CookieJar::new();
    };
    match CookieJar::load_from_file(path) {
        Ok(jar) => jar,
        Err(err) => {
            eprintln!(
                "rowser-app: the cookie file failed ({err}); starting with an empty cookie jar"
            );
            CookieJar::new()
        }
    }
}

/// Saves the cookie file when the jar changed since `saved_revision`
/// (D80 — the revision gate: the fetch-drain tick must not rewrite the
/// file per pass). `None` path skips quietly (the load already reported
/// the missing directory). A failed save reports and returns
/// `saved_revision` — the next change retries (the D26 posture — the
/// cookies stay in memory meanwhile).
fn save_cookies_if_changed(jar: &CookieJar, saved_revision: u64, path: Option<&Path>) -> u64 {
    if jar.revision() == saved_revision {
        return saved_revision;
    }
    let Some(path) = path else {
        return saved_revision;
    };
    match jar.save_to_file(path) {
        Ok(()) => jar.revision(),
        Err(err) => {
            eprintln!(
                "rowser-app: the cookie file save failed ({err}); the cookies stay in memory"
            );
            saved_revision
        }
    }
}

/// The page's storage binding (D79): the origin the document URL
/// produces (`Url::origin` — http/https only; a file/default page carries
/// no origin and binds nothing), the store's entries for it, and the
/// session map's entries for it preload into the realm. Returns the
/// bound origin — `None` when the page carries no origin or the store
/// fails (reported; the page binds without storage — the D26 degrade).
fn bind_page_storage(
    script: &mut JsEngine,
    url: Option<&Url>,
    storage: &mut Option<Storage>,
    session: &mut BTreeMap<String, Vec<(String, String)>>,
) -> Option<String> {
    let origin = url.and_then(|url| url.origin())?;
    if storage.is_none() {
        *storage = open_profile_storage();
    }
    let local_entries = match storage
        .as_ref()
        .and_then(|store| store.entries(&origin).ok())
    {
        Some(entries) => entries,
        None => {
            eprintln!(
                "rowser-app: the storage preload for {origin} failed; the page binds without \
                 web storage"
            );
            return None;
        }
    };
    let session_entries = session.get(&origin).cloned().unwrap_or_default();
    if let Err(err) = script.bind_storage(&origin, &local_entries, &session_entries) {
        eprintln!("rowser-app: the storage binding for {origin} failed ({err})");
        return None;
    }
    Some(origin)
}

/// Binds the realm's `document.cookie` surface (leg 76, D84): the jar's
/// script-visible header for the page URL (HttpOnly excluded — the
/// script-visibility rule) preloads into the realm's mirror. Returns the
/// setting host the realm's writes drain under (the page URL's host —
/// the realm never guesses an origin), or `None` when the page carries
/// no URL (the file/default posture — no cookie binding; the D79
/// rationale extends). A bind failure degrades with a report (the D26
/// posture — the page binds without cookies, the window survives).
fn bind_page_cookies(
    script: &mut JsEngine,
    url: Option<&Url>,
    jar: Option<&CookieJar>,
) -> Option<String> {
    let url = url?;
    let visible = jar
        .and_then(|jar| jar.visible_header(url, wall_now_ms()))
        .unwrap_or_default();
    if let Err(err) = script.bind_cookies(&visible) {
        eprintln!("rowser-app: the cookie binding failed ({err})");
        return None;
    }
    Some(url.host.clone())
}

/// Extracts the presented document's title (D137 — the history
/// recording's title source): the text of the **first** `title`
/// element in document order (the D107 realm-side walk shape — the
/// whole tree; the v0 parser synthesizes no head/body, so the walk
/// recurses), `None` when the document carries no `title` element.
/// The text is the element's `text_content` (the D32 shape — direct
/// text children, character references decoded; the recorded
/// refinement: nested markup and surrounding whitespace ride as-is —
/// no trim).
fn document_title(document: &rowser_dom::Document) -> Option<String> {
    fn walk(node: &rowser_dom::Node) -> Option<String> {
        match node {
            rowser_dom::Node::Element(element) => {
                if element.name == "title" {
                    return Some(element.text_content());
                }
                element.children.iter().find_map(walk)
            }
            rowser_dom::Node::Text(_)
            | rowser_dom::Node::Doctype(_)
            | rowser_dom::Node::Comment(_) => None,
        }
    }
    document.children.iter().find_map(walk)
}

/// The history listing's row cap (D138 v0 — the listing reads at most
/// this many visits; pagination rides a measured need). The store's
/// limit cuts at the query level (D136).
const HISTORY_LISTING_LIMIT: usize = 200;

/// Builds the windowed history listing's HTML from the store's current
/// state (D138): the query-aware read — [`Storage::search`] when the
/// query is present (the empty query matches every visit — the D136
/// browser shape), [`Storage::visits`] otherwise — capped at
/// [`HISTORY_LISTING_LIMIT`], mapped through the display layer
/// (`rowser_ui::history` — the D138 pure surface). Report-and-continue
/// (the D26 posture): a failed read reports and the listing renders
/// empty; no store (the open already reported — the D26 degrade) renders
/// the empty state without a second report.
fn history_listing_html(storage: Option<&Storage>, query: Option<&str>) -> String {
    let visits = match storage {
        None => Vec::new(),
        Some(store) => match query {
            Some(query) => match store.search(query, HISTORY_LISTING_LIMIT) {
                Ok(visits) => visits,
                Err(err) => {
                    eprintln!(
                        "rowser-app: the history search failed ({err}); the listing renders \
                         empty"
                    );
                    Vec::new()
                }
            },
            None => match store.visits(HISTORY_LISTING_LIMIT) {
                Ok(visits) => visits,
                Err(err) => {
                    eprintln!(
                        "rowser-app: the history listing read failed ({err}); the listing \
                         renders empty"
                    );
                    Vec::new()
                }
            },
        },
    };
    rowser_ui::history::listing_html(&rowser_ui::history::entries_from_visits(&visits), query)
}

/// The bookmark listing's row cap (D140 v0 — the listing reads at most
/// this many bookmarks; pagination rides a measured need — the D138
/// history cap's sibling). The store's limit cuts at the query level
/// (D139).
const BOOKMARK_LISTING_LIMIT: usize = 200;

/// Builds the windowed bookmark listing's HTML from the store's current
/// state (D140): the query-aware read — [`Storage::search_bookmarks`]
/// when the query is present (the empty query matches every bookmark —
/// the D139 browser shape), [`Storage::bookmarks`] otherwise — capped at
/// [`BOOKMARK_LISTING_LIMIT`], mapped through the display layer
/// (`rowser_ui::bookmarks` — the D140 pure surface). Report-and-continue
/// (the D26 posture): a failed read reports and the listing renders
/// empty; no store (the open already reported — the D26 degrade) renders
/// the empty state without a second report.
fn bookmark_listing_html(storage: Option<&Storage>, query: Option<&str>) -> String {
    let bookmarks = match storage {
        None => Vec::new(),
        Some(store) => match query {
            Some(query) => match store.search_bookmarks(query, BOOKMARK_LISTING_LIMIT) {
                Ok(bookmarks) => bookmarks,
                Err(err) => {
                    eprintln!(
                        "rowser-app: the bookmark search failed ({err}); the listing \
                         renders empty"
                    );
                    Vec::new()
                }
            },
            None => match store.bookmarks(BOOKMARK_LISTING_LIMIT) {
                Ok(bookmarks) => bookmarks,
                Err(err) => {
                    eprintln!(
                        "rowser-app: the bookmark listing read failed ({err}); the \
                         listing renders empty"
                    );
                    Vec::new()
                }
            },
        },
    };
    rowser_ui::bookmarks::listing_html(
        &rowser_ui::bookmarks::entries_from_bookmarks(&bookmarks),
        query,
    )
}

/// The download shelf listing's row cap (D143 v0 — the listing reads at
/// most this many downloads; pagination rides a measured need — the
/// D138/D140 caps' siblings). The store's limit cuts at the query level
/// (D142).
pub(crate) const DOWNLOAD_LISTING_LIMIT: usize = 200;

/// Builds the windowed download shelf's HTML from the store's current
/// state (D143/D144): the query-aware read — [`Storage::search_downloads`]
/// when the query is present (the empty query matches every download —
/// the D142 browser shape), [`Storage::downloads`] otherwise — capped at
/// [`DOWNLOAD_LISTING_LIMIT`], mapped through the display layer
/// (`rowser_ui::downloads` — the D143/D144 pure surface). The shelf
/// carries the search form + the per-row delete forms (the D138/D140/
/// D141 sibling shapes). Report-and-continue (the D26 posture): a failed
/// read reports and the shelf renders empty; no store (the open already
/// reported — the D26 degrade) renders the empty state without a second
/// report.
fn download_listing_html(storage: Option<&Storage>, query: Option<&str>) -> String {
    let downloads = match storage {
        None => Vec::new(),
        Some(store) => match query {
            Some(query) => match store.search_downloads(query, DOWNLOAD_LISTING_LIMIT) {
                Ok(downloads) => downloads,
                Err(err) => {
                    eprintln!(
                        "rowser-app: the download search failed ({err}); the shelf \
                         renders empty"
                    );
                    Vec::new()
                }
            },
            None => match store.downloads(DOWNLOAD_LISTING_LIMIT) {
                Ok(downloads) => downloads,
                Err(err) => {
                    eprintln!(
                        "rowser-app: the download shelf listing read failed ({err}); the shelf \
                         renders empty"
                    );
                    Vec::new()
                }
            },
        },
    };
    rowser_ui::downloads::listing_html(
        &rowser_ui::downloads::entries_from_downloads(&downloads),
        query,
    )
}

/// The settings page's known-keys vocabulary (D160 — the producer
/// layer's grammar, the D141/D144 precedent): the (key, label) pairs
/// the settings page renders + the set intercept accepts. The v0 set
/// rides the four concrete C11 items, each with its consumer wiring
/// landed (leg 153, D161 — the search engine — the omnibox fallback;
/// the homepage — the bare launch; the theme — the chrome band; the
/// downloads directory — the download path); the privacy toggles and
/// the experimental-features flag ride the recorded refinement list
/// (the semantics undecided).
pub(crate) const SETTINGS_KEYS: &[(&str, &str)] = &[
    ("search_engine", "Search engine"),
    ("homepage", "Homepage"),
    ("theme", "Theme"),
    ("downloads_dir", "Downloads directory"),
];

/// The search-engine template's query placeholder (leg 153, D161 —
/// features.md C2's "search fallback (configurable search engine)"):
/// the settings store's `search_engine` value rides the OpenSearch
/// shape — a URL template carrying this placeholder, which the omnibox
/// fallback replaces with the encoded query (the browser convention).
/// A template without the placeholder fails closed (the caller reports
/// — the query parameter's name is never guessed).
const SEARCH_TERMS_PLACEHOLDER: &str = "{searchTerms}";

/// Percent-encodes an omnibox search query for the search-engine
/// template (leg 153, D161): the `application/x-www-form-urlencoded`
/// shape — the space rides `+`, the unreserved set (`A-Z a-z 0-9` +
/// `*-._`) rides as-is, and every other byte rides `%XX` over its
/// UTF-8 encoding (the WHATWG urlencoded serializer's unreserved set).
/// The encoder is pure (the D39 class — the pins ride the shape
/// directly).
fn encode_search_query(query: &str) -> String {
    let mut encoded = String::with_capacity(query.len());
    for byte in query.as_bytes() {
        match byte {
            b' ' => encoded.push('+'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                encoded.push(*byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Builds the windowed settings page's HTML from the store's current
/// state (D160): the known-keys read — [`Storage::get_setting`] per
/// vocabulary key — mapped through the display layer
/// (`rowser_ui::settings` — the D160 pure surface). Report-and-continue
/// (the D26 posture): a failed read reports and the entry renders
/// unset; no store (the open already reported — the D26 degrade)
/// renders every entry unset without a second report.
fn settings_listing_html(storage: Option<&Storage>) -> String {
    let entries: Vec<SettingEntry> = SETTINGS_KEYS
        .iter()
        .map(|(key, label)| {
            let value = match storage {
                None => None,
                Some(store) => match store.get_setting(key) {
                    Ok(value) => value,
                    Err(err) => {
                        eprintln!(
                            "rowser-app: the settings read for {key} failed ({err}); the \
                             entry renders unset"
                        );
                        None
                    }
                },
            };
            SettingEntry {
                key: (*key).to_owned(),
                label: (*label).to_owned(),
                value,
            }
        })
        .collect();
    rowser_ui::settings::settings_page_html(&entries)
}

/// Records one visit of the presented page (D137 — the D136 history
/// store's first consumer): the site key is the URL's host (the
/// D136-recorded v0 producer shape — the eTLD+1/registrable-domain
/// refinement rides the D85/D86 site-rule map), the wall time is
/// host-driven (the D68 posture), and the title rides the caller's
/// read of the presented document.
///
/// Fail-open gates (the D26/D79 postures): no base URL (the
/// file/default entries — no URL to attribute), an empty host (the
/// opaque shape — the D56 fail-closed class; the parser rejects empty
/// hosts, so the gate rides defensive), or an absent store (the open
/// already reported) records nothing. A failed record reports and the
/// window survives (the D26 posture).
fn record_history_visit(storage: Option<&Storage>, url: Option<&Url>, title: Option<&str>) {
    let Some(url) = url else {
        // The file/default entries carry no URL to attribute (the D79
        // rationale extends — no origin, no binding, no visit).
        return;
    };
    if url.host.is_empty() {
        // The opaque shape carries no host to attribute (the D56
        // fail-closed class — the parser rejects empty hosts, so this
        // gate rides defensive).
        return;
    }
    let Some(storage) = storage else {
        // The store open already reported (the D26 degrade) — the visit
        // records nowhere; the window survives.
        return;
    };
    let url_text = url.to_string();
    if let Err(err) = storage.record_visit(&url_text, &url.host, title, wall_now_ms()) {
        eprintln!(
            "rowser-app: the visit to {url_text} did not record ({err}); the window survives"
        );
    }
}

/// One storage-drain pass (D79): take the realm's queued writes and apply
/// them — local writes to the store under the bound origin, session
/// writes to the app's per-run session map (origin-keyed). The tick
/// rides it after the fetch drain; the page-load checkpoint, the
/// pre-replacement drain, and the exit flush ride it too.
///
/// Report-and-continue (the D26 posture): a seam or store failure
/// reports and the run survives — the realm's mirror stays authoritative
/// for reads (the recorded refinement: a failed drain write is not
/// retried; the next write to the key re-syncs it).
fn drain_storage_writes(
    script: &mut JsEngine,
    storage: &mut Option<Storage>,
    origin: Option<&str>,
    session: &mut BTreeMap<String, Vec<(String, String)>>,
) {
    let writes = match script.take_storage_writes() {
        Ok(writes) => writes,
        Err(err) => {
            eprintln!("rowser-app: the script tick could not read pending storage writes ({err})");
            return;
        }
    };
    for write in writes {
        let Some(origin) = origin else {
            // Unreachable through the binding (writes exist only while
            // the realm is bound): report rather than guess.
            eprintln!("rowser-app: a queued storage write arrived without a bound origin");
            continue;
        };
        match write.kind {
            StorageWriteKind::Local => {
                let Some(store) = storage.as_mut() else {
                    eprintln!("rowser-app: a local storage write arrived without a store");
                    continue;
                };
                if let Err(err) = apply_local_write(store, origin, &write.op) {
                    eprintln!("rowser-app: the storage write for {origin} failed ({err})");
                }
            }
            StorageWriteKind::Session => apply_session_write(session, origin, &write.op),
        }
    }
}

/// Applies one local write to the store (D79); the store's error rides
/// through as the rendered message (the D26 report posture).
fn apply_local_write(store: &mut Storage, origin: &str, op: &StorageWriteOp) -> Result<(), String> {
    match op {
        StorageWriteOp::Set { key, value } => {
            store.set(origin, key, value).map_err(|err| err.to_string())
        }
        StorageWriteOp::Remove { key } => store.remove(origin, key).map_err(|err| err.to_string()),
        StorageWriteOp::Clear => store.clear(origin).map_err(|err| err.to_string()),
    }
}

/// Applies one session write to the app's per-run session map (D79):
/// the memory-only mirror (an overwrite keeps the key's position — the
/// store's rowid contract extends; `clear` drops the origin's map).
fn apply_session_write(
    session: &mut BTreeMap<String, Vec<(String, String)>>,
    origin: &str,
    op: &StorageWriteOp,
) {
    match op {
        StorageWriteOp::Set { key, value } => {
            let entries = session.entry(origin.to_owned()).or_default();
            match entries.iter_mut().find(|(existing, _)| existing == key) {
                Some((_, slot)) => *slot = value.clone(),
                None => entries.push((key.clone(), value.clone())),
            }
        }
        StorageWriteOp::Remove { key } => {
            if let Some(entries) = session.get_mut(origin) {
                entries.retain(|(existing, _)| existing != key);
            }
        }
        StorageWriteOp::Clear => {
            session.remove(origin);
        }
    }
}

/// One cookie-drain pass (leg 76, D84): take the realm's queued
/// `document.cookie` writes, parse each raw string with the D65
/// `parse_set_cookie` (the cookie policy stays in rowser-net), and store
/// it through the jar's script-write path (the HttpOnly rules ride
/// there — a write targeting an HttpOnly slot is the browser shape:
/// silently ignored). Then re-push the jar's script-visible header into
/// the realm's mirror (the fetch drain's `Set-Cookie` headers land
/// host-side; the mirror tracks the jar, not the optimistic writes).
/// The tick rides it after the storage drain; the page-load checkpoint,
/// the pre-replacement drain, and the exit flush ride it too.
///
/// Report-and-continue (the D26 posture): a seam or parse failure
/// reports and the run survives — the realm's mirror stays authoritative
/// for reads until the next re-push.
fn drain_cookie_writes(
    script: &mut JsEngine,
    navigation: Option<&mut Navigation>,
    host: Option<&str>,
    url: Option<&Url>,
    now_ms: u64,
) {
    let writes = match script.take_cookie_writes() {
        Ok(writes) => writes,
        Err(err) => {
            eprintln!("rowser-app: the script tick could not read pending cookie writes ({err})");
            return;
        }
    };
    // The jar materializes once (the writes insert through it; the
    // re-push reads the same borrow immutably).
    let mut jar = navigation.map(|navigation| navigation.client_mut().jar_mut());
    for write in &writes {
        let Some(host) = host else {
            // Unreachable through the binding (writes exist only while
            // the realm is bound): report rather than guess.
            eprintln!("rowser-app: a queued cookie write arrived without a bound host");
            continue;
        };
        let cookie = match parse_set_cookie(write, now_ms) {
            Ok(cookie) => cookie,
            Err(err) => {
                eprintln!("rowser-app: a queued cookie write could not be parsed ({err})");
                continue;
            }
        };
        match jar.as_deref_mut() {
            Some(jar) => {
                if !jar.insert_script(host, cookie) {
                    // The browser shape: a write targeting an HttpOnly
                    // slot is ignored — script cannot overwrite HttpOnly
                    // cookies (the jar's script-write guard, D84).
                }
            }
            None => {
                eprintln!("rowser-app: a queued cookie write arrived without a jar");
            }
        }
    }
    // Re-push the jar's script-visible header into the realm's mirror.
    if let (Some(url), Some(jar)) = (url, jar.as_deref()) {
        let visible = jar.visible_header(url, now_ms).unwrap_or_default();
        if let Err(err) = script.sync_cookie_visibility(&visible) {
            eprintln!("rowser-app: the cookie visibility re-push failed ({err})");
        }
    }
}

/// Builds the page's script surface (D60 + D73 + D79 + D83 + D84): a
/// fresh engine, the storage binding when the document URL carries an
/// origin (the preload rides the store + the session map —
/// [`bind_page_storage`]), the cookie binding (the jar's visible header
/// preloads into the realm's mirror — [`bind_page_cookies`]), hydration,
/// the baseline realm signature (the realm state the presented layout
/// represents — captured between hydration and the page-load script
/// pass), the page-load script pass, the page-load storage drain, and
/// the page-load cookie drain. Returns the engine, the bound origin
/// (`None` while the page carries no storage binding), the bound cookie
/// host (`None` while the realm carries no cookie binding), and the
/// baseline signature. Fail-fast at the realm level (the D36 discipline
/// — the callers map it onto their own failure paths); the storage and
/// cookie sides degrade with a report (D26).
fn build_script_surface(
    document: &rowser_dom::Document,
    origin_label: &str,
    url: Option<&Url>,
    mut navigation: Option<&mut Navigation>,
    storage: &mut Option<Storage>,
    session: &mut BTreeMap<String, Vec<(String, String)>>,
) -> Result<(JsEngine, Option<String>, Option<String>, String), WindowError> {
    let mut script = JsEngine::new().map_err(WindowError::Script)?;
    let bound_origin = bind_page_storage(&mut script, url, storage, session);
    // D84: the cookie binding — the jar's visible header preloads into
    // the realm's mirror; the setting host rides the return.
    let cookie_host =
        bind_page_cookies(&mut script, url, navigation.as_deref().map(Navigation::jar));
    // D94: the history binding — the document URL seeds the realm's
    // single history entry (the realm restarts per navigation — the
    // D79 posture; the app-side session stack is the recorded future
    // shape).
    script.bind_history(url).map_err(WindowError::Script)?;
    script.hydrate(document).map_err(WindowError::Script)?;
    // D83: the baseline signature — the realm state the presented layout
    // represents (the hydrated mirror). The page-load script writes that
    // follow diverge from it, and the first tick's sync re-lays-out the
    // page from the realm snapshot.
    let realm_signature = script.realm_signature().map_err(WindowError::Script)?;
    // D73 + D133 (G1) + D134 (G7): the page-load script pass — the
    // external src slots fetch through the navigation surface, resolved
    // against the document URL (the realm binding's url); the pass
    // closes with the page's `load` dispatch.
    execute_page_scripts(
        &mut script,
        document,
        origin_label,
        url,
        navigation.as_deref_mut(),
    );
    drain_storage_writes(&mut script, storage, bound_origin.as_deref(), session);
    // D84: the fresh realm's page-load cookie drain.
    drain_cookie_writes(
        &mut script,
        navigation,
        cookie_host.as_deref(),
        url,
        wall_now_ms(),
    );
    Ok((script, bound_origin, cookie_host, realm_signature))
}

/// Builds the net request for one queued fetch (leg 67, D75; leg 73, D81
/// moved the URL parse to the policy pass — the caller hands the parsed
/// URL in): the method token maps onto the net stack's method model, the
/// string body rides the request, and the init's header pairs ride in
/// registration order (leg 81, D89 — the D81 simplicity gate reads them;
/// the drain adds the `Origin` header after the page's headers for the
/// cross-origin shape).
fn build_fetch_request(fetch: &PendingFetch, url: &Url) -> Request {
    Request {
        method: fetch_method(&fetch.method),
        url: url.clone(),
        headers: fetch.headers.clone(),
        body: fetch.body.clone(),
    }
}

/// Maps the fetch method token onto the net stack's method model (leg 67,
/// D75): the common set case-insensitively; unlisted tokens ride the open
/// `Other` escape verbatim (the realm's token gate already keeps
/// separators and control characters off the wire).
fn fetch_method(token: &str) -> Method {
    match token.to_ascii_uppercase().as_str() {
        "GET" => Method::Get,
        "HEAD" => Method::Head,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "DELETE" => Method::Delete,
        "OPTIONS" => Method::Options,
        "PATCH" => Method::Patch,
        other => Method::Other(other.to_owned()),
    }
}

/// The shell's wall clock in ms since the Unix epoch (the D56 posture —
/// mirrors the navigation surface's clock: the net stack stays
/// host-driven; the fetch drain feeds the cookie jar's expiry filter the
/// same time base navigations ride). A clock reading before the epoch is
/// a broken system clock; 0 is the harmless floor.
fn wall_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Presents the embedded default start page (D50), the real content of the
/// HTML file at `html` when given (leg 17, D36), the document fetched
/// from `url` (leg 61, D69), the session's newest recorded visit on a
/// bare launch — the session restore (leg 142, C9 — the default page
/// presents when no session is recorded or the restore fails), the
/// internal history listing built from
/// the D136 visit store when `history` is set (leg 131, D138 — features.md
/// C4's listing half), the internal bookmark listing built from
/// the D139 bookmark store when `bookmarks` is set (leg 133, D140 —
/// features.md C5's listing half), or the internal download shelf built
/// from the D142 download store when `downloads` is set (leg 136, D143 —
/// features.md C6's listing half), or the internal settings page built
/// from the D160 settings store when `settings` is set (leg 152, D160 —
/// features.md C11's surface), through the wgpu
/// backend when a usable GPU exists; otherwise keeps the plain empty
/// window (D4 fallback). The page's script surface (engine + hydration,
/// D60) resolves with it — fail-fast. `initial_scroll` (px) is the starting
/// scroll offset, clamped to the page's scrollable range (leg 18, D37);
/// keyboard and wheel events scroll the page from there.
///
/// # Errors
///
/// Returns [`WindowError::Read`], [`WindowError::Navigation`], or
/// [`WindowError::Content`] if the initial document cannot be read,
/// fetched, or rendered — resolved before the event loop starts, so no
/// window is created ([`resolve_initial_page`]/[`resolve_url_page`]) —
/// [`WindowError::EventLoop`] if the event loop cannot be created or run,
/// [`WindowError::Window`] if window creation fails, and
/// [`WindowError::Gpu`] if wgpu rendering fails after the window was
/// consumed (the window cannot be shown afterwards).
///
/// The entry-shape vocabulary rides as flags — each document source
/// adds its own flag (the arg count follows the `paint_box`/
/// `run_fragment` precedent; a params-struct restructure rides a
/// recorded refinement).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    exit_after: Option<Duration>,
    html: Option<&Path>,
    url: Option<&Url>,
    initial_scroll: f32,
    history: bool,
    bookmarks: bool,
    downloads: bool,
    settings: bool,
    control_port: Option<u16>,
    control_stdio: bool,
    control_http_port: Option<u16>,
    webdriver_port: Option<u16>,
) -> Result<(), WindowError> {
    // The control surface binds before the event loop starts (the D36
    // discipline — a bad port never consumes a window): the localhost
    // line listener the tick pumps (the D49 thin control plane's wire
    // end, leg 167). `None` is the default posture (the surface is
    // opt-in via `--control`).
    let control = match control_port {
        Some(port) => {
            let listener = control::ControlListener::bind(port).map_err(WindowError::Control)?;
            // The lifecycle report rides stderr (the diagnostics band —
            // every other window report rides it; the leg-174 stdio
            // transport reserves stdout for the JSON-RPC protocol when
            // the surfaces coexist).
            eprintln!(
                "rowser-app: control surface listening on {}",
                listener.local_addr()
            );
            Some(listener)
        }
        None => None,
    };
    // The stdio transport spawns before the event loop starts (the D36
    // discipline — the spawn failure fails fast): the reader thread
    // frames stdin's newline-delimited lines into the bounded channel;
    // the tick pumps the window side (leg 174 — the D182 standard MCP
    // transport). The report rides stderr — stdout carries only the
    // JSON-RPC protocol (the transport's contract).
    let control_stdio = if control_stdio {
        let transport = control_stdio::StdioTransport::spawn().map_err(WindowError::Control)?;
        eprintln!("rowser-app: control-stdio surface riding (stdin/stdout)");
        Some(transport)
    } else {
        None
    };
    // The Streamable HTTP MCP transport binds before the event loop
    // starts (the D36 discipline — a bad port never consumes a window):
    // the localhost HTTP listener the tick pumps (leg 176 — the D184
    // second standard MCP transport). `None` is the default posture
    // (the surface is opt-in via `--control-http`). The bind failure
    // rides `WindowError::Control` (the variant's meaning extends to
    // "the control surface failed to start" — the D182 posture).
    let control_http = match control_http_port {
        Some(port) => {
            let listener =
                control_http::ControlHttpListener::bind(port).map_err(WindowError::Control)?;
            // The lifecycle report rides stderr (the diagnostics band —
            // the leg-174 stdout contract).
            eprintln!(
                "rowser-app: control-http surface listening on {}",
                listener.local_addr()
            );
            Some(listener)
        }
        None => None,
    };
    // The WebDriver endpoint binds before the event loop starts (the
    // D36 discipline — a bad port never consumes a window): the
    // localhost HTTP listener the tick pumps (leg 168 — the D49 thin
    // control plane's second surface). `None` is the default posture
    // (the surface is opt-in via `--webdriver`).
    let webdriver = match webdriver_port {
        Some(port) => {
            let listener =
                webdriver::WebDriverListener::bind(port).map_err(WindowError::WebDriver)?;
            // The lifecycle report rides stderr (the diagnostics band —
            // the leg-174 stdio transport reserves stdout for the
            // JSON-RPC protocol when the surfaces coexist).
            eprintln!(
                "rowser-app: WebDriver endpoint listening on {}",
                listener.local_addr()
            );
            Some(listener)
        }
        None => None,
    };
    // Resolve the document before the event loop starts (D36/D50/D69): a
    // missing, unreadable, unfetchable, or invalid page fails fast with a
    // clear error instead of opening a window that cannot show it. The URL
    // entry fetches through the production navigation surface (the
    // SocketConnector over the bundled roots, D69) and hands the surface
    // plus the document's base URL to the windowed state — the D68
    // click→navigate wiring goes live for URL-loaded pages.
    // C9: the bare launch's session-restore outcome (leg 142) — the URL
    // entry's shape rides the restored page (the origin label + the
    // surface bindings read it below); the recording site skips it (a
    // restore is not a navigation). `None` for every other entry shape.
    let mut restored_url: Option<Url> = None;
    // D161: the bare launch's homepage outcome (leg 153 — the settings
    // store's `homepage` consumer): the bare launch with no session
    // restore rides the configured homepage (the implicit entry's
    // posture — a failure falls back to the default page). The homepage
    // presentation records its visit (a genuine navigation — the D137
    // recording site rides it; the restore's skip posture does not
    // extend). `None` for every other entry shape.
    let mut homepage_url: Option<Url> = None;
    // D161: the profile store opens once for every entry shape — the
    // listing arms build their HTML from it, the realm binding reads it
    // (`bind_page_storage` rides the present store; a URL-less page
    // carries no realm binding but the store still rides the window —
    // the internal pages' form intercepts + the settings consumers read
    // it), and `WindowApp` carries it (the D137/D140/D143/D144
    // intercepts + the D161 consumers). The open reports on failure and
    // the run proceeds without the store (the D26 degrade — the
    // intercepts' absent-store gates ride; the listing entries' prior
    // per-arm opens collapse into this one).
    let profile_store = open_profile_storage();
    let (
        page,
        scroll,
        framebuffer,
        mut navigation,
        base_url,
        cookie_path,
        cookies_saved_revision,
        csp,
        csp_report_only,
        ws_connector,
    ) = if history {
        // D138: the history entry — the windowed page presents the
        // internal listing built from the D136 visit store. The profile
        // store opens like the URL entry's (the open reports and the
        // listing renders the empty state when it fails — the D26
        // degrade); the navigation surface rides so the listing's row
        // anchors navigate like any page's links (the D68 wiring). The
        // listing itself carries no URL: no base URL (the recorded row
        // hrefs are absolute), no cookie binding, no visit recorded for
        // its own presentation.
        let cookie_path = profile_cookies_path();
        let jar = load_profile_cookies(cookie_path.as_deref());
        let saved_revision = jar.revision();
        let connector = Arc::new(SocketConnector::new(bundled_roots()));
        let nav = Navigation::with_jar(connector.clone(), jar);
        let listing_html = history_listing_html(profile_store.as_ref(), None);
        let (page, scroll, framebuffer) = build_initial_page(&listing_html, initial_scroll)?;
        (
            page,
            scroll,
            framebuffer,
            Some(nav),
            None,
            cookie_path,
            saved_revision,
            None,
            None,
            Some(connector),
        )
    } else if bookmarks {
        // D140: the bookmark entry — the windowed page presents the
        // internal listing built from the D139 bookmark store. The
        // profile store opens like the history entry's (the open reports
        // and the listing renders the empty state when it fails — the
        // D26 degrade); the navigation surface rides so the listing's
        // row anchors navigate like any page's links (the D68 wiring).
        // The listing itself carries no URL: no base URL (the recorded
        // row hrefs are absolute), no cookie binding, no visit recorded
        // for its own presentation.
        let cookie_path = profile_cookies_path();
        let jar = load_profile_cookies(cookie_path.as_deref());
        let saved_revision = jar.revision();
        let connector = Arc::new(SocketConnector::new(bundled_roots()));
        let nav = Navigation::with_jar(connector.clone(), jar);
        let listing_html = bookmark_listing_html(profile_store.as_ref(), None);
        let (page, scroll, framebuffer) = build_initial_page(&listing_html, initial_scroll)?;
        (
            page,
            scroll,
            framebuffer,
            Some(nav),
            None,
            cookie_path,
            saved_revision,
            None,
            None,
            Some(connector),
        )
    } else if downloads {
        // D143: the download shelf entry — the windowed page presents the
        // internal shelf built from the D142 download store. The profile
        // store opens like the sibling entries' (the open reports and the
        // shelf renders the empty state when it fails — the D26 degrade);
        // the navigation surface rides so the shelf's row anchors navigate
        // like any page's links (the D68 wiring — the D153 source-url
        // navigation; the recorded row hrefs are absolute, so the D68
        // absolute-only branch resolves them without a base).
        // The shelf itself carries no URL: no base URL (the recorded
        // source urls are opaque strings, not the page's base), no cookie
        // binding, no visit recorded for its own presentation.
        let cookie_path = profile_cookies_path();
        let jar = load_profile_cookies(cookie_path.as_deref());
        let saved_revision = jar.revision();
        let connector = Arc::new(SocketConnector::new(bundled_roots()));
        let nav = Navigation::with_jar(connector.clone(), jar);
        let listing_html = download_listing_html(profile_store.as_ref(), None);
        let (page, scroll, framebuffer) = build_initial_page(&listing_html, initial_scroll)?;
        (
            page,
            scroll,
            framebuffer,
            Some(nav),
            None,
            cookie_path,
            saved_revision,
            None,
            None,
            Some(connector),
        )
    } else if settings {
        // D160: the settings entry — the windowed page presents the
        // internal settings page built from the D160 settings store. The
        // profile store opens like the sibling entries' (the open reports
        // and the page renders the unset entries when it fails — the
        // D26 degrade); the navigation surface rides the established
        // internal-page shape. The page itself carries no URL: no base
        // URL, no cookie binding, no visit recorded for its own
        // presentation.
        let cookie_path = profile_cookies_path();
        let jar = load_profile_cookies(cookie_path.as_deref());
        let saved_revision = jar.revision();
        let connector = Arc::new(SocketConnector::new(bundled_roots()));
        let nav = Navigation::with_jar(connector.clone(), jar);
        let listing_html = settings_listing_html(profile_store.as_ref());
        let (page, scroll, framebuffer) = build_initial_page(&listing_html, initial_scroll)?;
        (
            page,
            scroll,
            framebuffer,
            Some(nav),
            None,
            cookie_path,
            saved_revision,
            None,
            None,
            Some(connector),
        )
    } else {
        match url {
            Some(url) => {
                // D80: the profile cookie file loads before the first
                // fetch — persistent cookies ride across restarts; the
                // revision the load left is the save gate's starting
                // point (the first fetch's cookies save at the first save
                // point or the exit flush).
                let cookie_path = profile_cookies_path();
                let jar = load_profile_cookies(cookie_path.as_deref());
                let saved_revision = jar.revision();
                // D100: one production connector rides both the navigation
                // surface and the WebSocket drain (the D99 transport shares
                // the D67 connect shape — one trust store, one timeout
                // posture).
                let connector = Arc::new(SocketConnector::new(bundled_roots()));
                let mut nav = Navigation::with_jar(connector.clone(), jar);
                let resolved = resolve_url_page(url, &mut nav, initial_scroll)?;
                (
                    resolved.page,
                    resolved.scroll,
                    resolved.framebuffer,
                    Some(nav),
                    Some(resolved.final_url),
                    cookie_path,
                    saved_revision,
                    resolved.csp,
                    resolved.csp_report_only,
                    Some(connector),
                )
            }
            None => {
                // C9 v0: the session restore — the bare launch (no
                // explicit document source) restores the session's newest
                // recorded visit (the decision + the attempt in
                // [`restore_session_page`]); the file entry (the positional
                // page) is explicit and never restores. Any failure falls
                // back to the default page (the D26 posture — the attempt
                // reports).
                let restored = if html.is_none() {
                    restore_session_page(profile_store.as_ref(), initial_scroll)
                } else {
                    None
                };
                // D161: the homepage consumer — a bare launch with no
                // session restore rides the settings store's `homepage`
                // (the implicit entry's posture — a failure falls back to
                // the default page). The homepage rides only when the
                // restore produced nothing (the user's previous session
                // wins — the D150 posture; the homepage is the
                // new-session page — features.md C11's item).
                let homepage = if restored.is_none() && html.is_none() {
                    homepage_entry(profile_store.as_ref(), initial_scroll)
                } else {
                    None
                };
                let is_restore = restored.is_some();
                match restored.or(homepage) {
                    Some(entry) => {
                        // The restore's URL rides the restore local (the
                        // recording site skips it — a restore is a
                        // continuation of the session); the homepage's
                        // URL rides the homepage local (the recording
                        // site records it — a genuine navigation; the
                        // D137 shape).
                        let entry_url = entry.resolved.final_url.clone();
                        if is_restore {
                            restored_url = Some(entry_url);
                        } else {
                            homepage_url = Some(entry_url);
                        }
                        (
                            entry.resolved.page,
                            entry.resolved.scroll,
                            entry.resolved.framebuffer,
                            Some(entry.navigation),
                            Some(entry.resolved.final_url),
                            entry.cookie_path,
                            entry.saved_revision,
                            entry.resolved.csp,
                            entry.resolved.csp_report_only,
                            Some(entry.connector),
                        )
                    }
                    None => {
                        let (page, scroll, framebuffer) =
                            resolve_initial_page(html, initial_scroll)?;
                        (
                            page,
                            scroll,
                            framebuffer,
                            None,
                            None,
                            None,
                            0,
                            None,
                            None,
                            None,
                        )
                    }
                }
            }
        }
    };
    // C9 + D161: the restored page's / the homepage's document URL ride
    // the origin label + the surface bindings (the storage/cookie/history/
    // script-resolution sites read the entry URL — both shapes are
    // http(s) pages like the URL entry's; the fallback/file shapes carry
    // no URL).
    let url = url.or(restored_url.as_ref()).or(homepage_url.as_ref());
    // D60 + D73 + D79 + D84 (+ D161): the page's script surface — the
    // fresh engine, the storage binding when the document URL carries an
    // origin (the profile store rides the window for every entry shape —
    // D161 — but the realm's binding stays origin-only: a file/default/
    // listing page binds nothing), the cookie binding (the jar's visible
    // header preloads — the file/default page carries no URL and binds
    // nothing), hydration,
    // the page-load script pass, and the page-load storage + cookie
    // drains ([`build_script_surface`]). Fail-fast (the D36
    // discipline): a page whose script surface cannot be built never
    // consumes a window; the storage and cookie sides degrade with a
    // report (D26).
    let origin = if history {
        // D138: the history entry's label — the listing carries no URL
        // (the internal page's origin label, the file/default shape's
        // sibling).
        "the history page".to_owned()
    } else if bookmarks {
        // D140: the bookmark entry's label — the same internal-page
        // posture.
        "the bookmarks page".to_owned()
    } else if downloads {
        // D143: the download shelf entry's label — the same internal-page
        // posture.
        "the downloads page".to_owned()
    } else if settings {
        // D160: the settings entry's label — the same internal-page
        // posture.
        "the settings page".to_owned()
    } else {
        match (url, html) {
            (Some(url), _) => url.to_string(),
            (None, Some(path)) => path.display().to_string(),
            (None, None) => "the default page".to_owned(),
        }
    };
    // D161: the settings consumers resolved at construction — the theme
    // (the chrome band's + the nav arrows' colors) and the downloads
    // directory (the download path's write target; the profile default
    // rides when the setting is unset or fails closed). Both re-resolve
    // after a settings-page write (the browser shape — the change never
    // waits for the next launch); the homepage + the search engine ride
    // at their consumption sites (the bare launch + the omnibox submit).
    let theme = read_theme(profile_store.as_ref());
    let downloads_dir = read_downloads_dir(profile_store.as_ref()).or_else(profile_downloads_dir);
    // D161: the profile store rides the window for every entry shape —
    // the realm's storage binding stays origin-only (a file/default/
    // listing page binds no origin), but the store itself carries the
    // app's feature surfaces (the internal pages' form intercepts +
    // the D161 consumers + the omnibox's profile-level reads).
    let mut storage = profile_store;
    let mut session = BTreeMap::new();
    let (script, bound_origin, cookie_host, realm_signature) = build_script_surface(
        page.document(),
        &origin,
        url,
        navigation.as_mut(),
        &mut storage,
        &mut session,
    )?;
    // D74: the realm's wall-clock origin — the realm's virtual clock
    // (D56) counts milliseconds from the surface's build.
    let script_epoch = Instant::now();
    let event_loop = EventLoop::new().map_err(WindowError::EventLoop)?;
    let mut app = WindowApp {
        deadline: exit_after.map(|duration| Instant::now() + duration),
        failure: None,
        window: None,
        window_id: None,
        renderer: None,
        degraded: false,
        page: Some(page),
        script: Some(script),
        script_epoch,
        realm_signature: Some(realm_signature),
        navigation,
        base_url,
        control,
        control_stdio,
        control_http,
        webdriver,
        csp,
        csp_report_only,
        storage,
        storage_origin: bound_origin,
        session_storage: session,
        cookie_host,
        cookie_path,
        cookies_saved_revision,
        downloads_dir,
        ws_connector,
        ws_sessions: Vec::new(),
        media_host: media::MediaHostState::new(),
        audio_sink: media::open_default_sink(),
        scroll,
        focus: FocusState::new(),
        form: FormState::new(),
        cursor: None,
        surface: (0, 0),
        canvas: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
        band_height: chrome::BAND_HEIGHT_PX,
        theme,
        tabs: vec![Tab::empty()],
        active_tab: 0,
        omnibox_focused: false,
        omnibox_text: String::new(),
        omnibox_suggestions: Vec::new(),
        omnibox_selected: None,
        context_menu: None,
        crash_probe: None,
        framebuffer,
        history_page: history,
        bookmarks_page: bookmarks,
        downloads_page: downloads,
        settings_page: settings,
        presented_query: None,
    };
    // D157/D162: the entry tab's session stack seeds at the entry URL —
    // the URL entry's document and the restored session's page are the
    // session's first back/forward stop (the restore rides the URL
    // entry's shape — the D150 posture); the file/default/listing
    // entries carry no URL and seed an empty stack (the nav buttons
    // stay disabled). The stack rides the tab (the D162 per-tab shape);
    // the tab's document bundle stays empty until the first switch
    // (the window carries the entry state live — the capture rides the
    // switch, not the seed).
    if let Some(url) = app.base_url.clone() {
        app.tabs[0].session_stack.push(url);
    }
    // D137: the URL entry's initial page records its visit — the same
    // recording-site shape the in-window navigation rides (the
    // file/default entries carry no base URL and record nothing — the
    // D79 rationale extends; the store opened with the script surface
    // above, so the URL entry's store is already open here). The
    // restored presentation records no visit (the C9 v0 posture — a
    // restore is a continuation of the session, not a navigation; the
    // session anchor stays the original visit's row). The homepage
    // presentation records its visit (the D161 posture — a genuine
    // navigation, not a session continuation; the gate rides
    // `restored_url`, which the homepage never sets).
    if restored_url.is_none() {
        let visit_title = app
            .page
            .as_ref()
            .and_then(|page| document_title(page.document()));
        record_history_visit(
            app.storage.as_ref(),
            app.base_url.as_ref(),
            visit_title.as_deref(),
        );
    }
    if let Some(deadline) = app.deadline {
        event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
    }
    let run_result = event_loop.run_app(&mut app);
    // D79 + D84: the exit flush — the final realm's queued storage and
    // cookie writes drain before the realm dies (the browser's
    // periodic-flush posture's exit-time end; report-and-continue — the
    // flush runs on both exit paths).
    if let Some(mut script) = app.script.take() {
        drain_storage_writes(
            &mut script,
            &mut app.storage,
            app.storage_origin.as_deref(),
            &mut app.session_storage,
        );
        // D84: the cookie exit flush — the final realm's queued cookie
        // writes reach the jar before it dies (the D80 cookie-file save
        // below sees the revision the drain bumped).
        drain_cookie_writes(
            &mut script,
            app.navigation.as_mut(),
            app.cookie_host.as_deref(),
            app.base_url.as_ref(),
            wall_now_ms(),
        );
    }
    // D80: the cookie flush — the jar's persistent cookies reach the
    // profile file before the process ends (the revision gate skips an
    // unchanged jar; report-and-continue — the flush runs on both exit
    // paths).
    let cookie_revision = app.navigation.as_ref().map(|navigation| {
        save_cookies_if_changed(
            navigation.jar(),
            app.cookies_saved_revision,
            app.cookie_path.as_deref(),
        )
    });
    if let Some(revision) = cookie_revision {
        app.cookies_saved_revision = revision;
    }
    run_result.map_err(WindowError::EventLoop)?;
    match app.failure {
        Some(err) => Err(err),
        None => {
            // The report rides stderr (the diagnostics band — the
            // leg-174 stdio transport reserves stdout for the JSON-RPC
            // protocol; the window-mode stdout carries only the protocol).
            eprintln!("rowser-app window closed (v{})", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
    }
}

/// The WPT tick loop's idle poll interval (leg 128): while the realm
/// carries no pending work (no timers, fetches, navigations, or live
/// WebSocket sessions), the loop polls the verdict probe at this
/// interval — the headless loop has no event source to block on (the
/// windowed loop blocks on events when `next_wake` is `None` — the D74
/// posture); a stuck test burns its budget instead.
const WPT_IDLE_POLL: Duration = Duration::from_millis(10);

/// The verdict probe's JS (leg 128, the D131-recorded design): the
/// `#summary` element's textContent once the harness has rendered it —
/// empty while the summary is absent (the harness has not completed).
/// The probe shape rides the leg-127 measured chain: the summary's id
/// rides `setAttribute` (the realm reflects it — the D120 rule),
/// `getElementById` reads the id attribute over the body subtree (the
/// summary lands under `#log` inside body), and `textContent`
/// concatenates the descendant text nodes.
const WPT_SUMMARY_PROBE: &str = r#"(function () {
    var element = document.getElementById("summary");
    if (!element) {
        return "";
    }
    var text = element.textContent;
    return typeof text === "string" ? text : "";
})()"#;

/// Reads the probe's verdict text off the app's realm (leg 128): the
/// D55 seam's `evaluate`; a non-string read degrades to empty (not
/// ready).
fn read_wpt_summary(app: &mut WindowApp) -> Result<String, ScriptError> {
    let Some(script) = app.script.as_mut() else {
        return Ok(String::new());
    };
    match script.evaluate(WPT_SUMMARY_PROBE)? {
        ScriptValue::String(text) => Ok(text),
        _ => Ok(String::new()),
    }
}

/// The WPT run half's production entry (leg 128): builds the per-run
/// navigation surface (the D67 connector over the bundled roots + a
/// fresh empty jar — no profile cookie file rides a WPT run; every test
/// process starts isolated) and delegates to [`run_wpt`].
pub(crate) fn run_wpt_entry(url: &Url, budget: Duration) -> Result<WptRunOutcome, WindowError> {
    let navigation = Navigation::new(Arc::new(SocketConnector::new(bundled_roots())));
    run_wpt(url, budget, navigation)
}

/// The WPT run half's per-test runner (leg 128, the D131-recorded
/// design's Rust half): headless page load + the bounded tick loop +
/// the `#summary` verdict probe — no window, no GPU, no display. The
/// production URL-entry fetch shape (D69) loads the test page through
/// the navigation surface; the script surface builds with a per-run
/// in-memory store (the profile file never rides a WPT run — every test
/// starts isolated); the page-load script pass (the D133 slot fetch +
/// the D134 load dispatch) runs inside the surface build. The loop then
/// ticks the realm against wall time until the probe reads a
/// classifiable `#summary` (the harness completed) or the budget
/// exhausts (the operational Timeout).
///
/// # Errors
///
/// Returns [`WindowError::Navigation`] when the test page cannot fetch,
/// [`WindowError::Script`] when the script surface fails to build, and
/// [`WindowError::Storage`] when the per-run store cannot open.
pub(crate) fn run_wpt(
    url: &Url,
    budget: Duration,
    mut navigation: Navigation,
) -> Result<WptRunOutcome, WindowError> {
    let start = Instant::now();
    // 1. The production URL-entry fetch shape (D69): fetch + parse +
    //    build the page — no window is ever created.
    let resolved = resolve_url_page(url, &mut navigation, 0.0)?;
    // 2. The per-run isolated store: the in-memory storage (the D77
    //    machinery) — the profile file never rides a WPT run (a test
    //    must not touch the user's profile; every run is isolated).
    let mut storage = Some(Storage::open_in_memory().map_err(WindowError::Storage)?);
    let mut session = BTreeMap::new();
    // 3. The script surface: the realm + hydration + the page-load
    //    script pass (the D133 external fetch + the D134 load dispatch)
    //    + the page-load storage/cookie drains — the same build the
    //    windowed URL entry rides (D60/D73/D79/D84).
    let (script, bound_origin, cookie_host, realm_signature) = build_script_surface(
        resolved.page.document(),
        &url.to_string(),
        Some(url),
        Some(&mut navigation),
        &mut storage,
        &mut session,
    )?;
    // 4. The headless windowed state: the same shape the windowed run
    //    drives, minus the window/GPU/event loop — the tick machinery
    //    (the timer/fetch/storage/cookie/WebSocket drains + the realm
    //    sync) is the real one.
    let mut app = WindowApp {
        deadline: None,
        failure: None,
        window: None,
        window_id: None,
        renderer: None,
        degraded: false,
        page: Some(resolved.page),
        script: Some(script),
        script_epoch: Instant::now(),
        realm_signature: Some(realm_signature),
        navigation: Some(navigation),
        base_url: Some(resolved.final_url),
        control: None,
        control_stdio: None,
        control_http: None,
        webdriver: None,
        csp: resolved.csp,
        csp_report_only: resolved.csp_report_only,
        storage,
        storage_origin: bound_origin,
        session_storage: session,
        cookie_host,
        cookie_path: None,
        cookies_saved_revision: 0,
        downloads_dir: None,
        ws_connector: None,
        ws_sessions: Vec::new(),
        media_host: media::MediaHostState::new(),
        audio_sink: None,
        scroll: resolved.scroll,
        focus: FocusState::new(),
        form: FormState::new(),
        cursor: None,
        surface: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
        canvas: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
        band_height: 0,
        theme: chrome::Theme::default(),
        tabs: vec![Tab::empty()],
        active_tab: 0,
        omnibox_focused: false,
        omnibox_text: String::new(),
        omnibox_suggestions: Vec::new(),
        omnibox_selected: None,
        context_menu: None,
        crash_probe: None,
        framebuffer: resolved.framebuffer,
        // D138: the WPT runner's page is never the internal history
        // listing — the form intercept stays off.
        history_page: false,
        // D140: likewise for the internal bookmark listing.
        bookmarks_page: false,
        // D144: likewise for the internal download shelf.
        downloads_page: false,
        // D160: likewise for the internal settings page.
        settings_page: false,
        // D145: the WPT page never carries a presented query.
        presented_query: None,
    };
    // 5. The bounded tick loop: probe → budget → tick → sleep until the
    //    next wake (capped by the remaining budget). The verdict probe
    //    rides the D55 seam; a probe failure reports once and the loop
    //    keeps probing (the budget cuts a persistent failure).
    let mut summary = String::new();
    let mut probe_reported = false;
    loop {
        match read_wpt_summary(&mut app) {
            Ok(text) if !text.is_empty() => {
                summary = text;
                if let Some(verdict) = classify_wpt_summary(&summary) {
                    return Ok(WptRunOutcome { verdict, summary });
                }
            }
            Ok(_) => {}
            Err(err) if !probe_reported => {
                eprintln!("rowser-app: the WPT verdict probe failed at {url} ({err})");
                probe_reported = true;
            }
            Err(_) => {}
        }
        if start.elapsed() >= budget {
            // The budget exhausted: the harness never rendered a
            // verdict — the operational Timeout.
            return Ok(WptRunOutcome {
                verdict: WptVerdict::Timeout,
                summary,
            });
        }
        app.tick_scripts();
        let remaining = budget.saturating_sub(start.elapsed());
        let wake = app
            .next_wake()
            .unwrap_or_else(|| Instant::now() + WPT_IDLE_POLL);
        let sleep_for = wake
            .saturating_duration_since(Instant::now())
            .min(remaining);
        if !sleep_for.is_zero() {
            std::thread::sleep(sleep_for);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream as StdTcpStream};
    use std::rc::Rc;
    use std::sync::{Arc, Mutex, mpsc};

    use super::*;
    use crate::control_stdio::{StdioFrame, StdioTransport};
    use rowser_net::{
        WsError, WsFrame, WsOpcode, build_close_payload, decode_frame, encode_frame, ws_accept_key,
    };
    use rowser_render::Color;
    use rowser_script::MediaLoadIntent;
    use rowser_storage::DownloadState;

    // The agent control surface pins (leg 167 — the charter P1 control
    // plane, D49).
    use crate::control::{
        ControlCommand, ControlListener, JSONRPC_INVALID_PARAMS, JSONRPC_INVALID_REQUEST,
        JSONRPC_METHOD_NOT_FOUND, JSONRPC_PARSE_ERROR, MCP_PROTOCOL_VERSION, dispatch_command,
        handle_mcp_message, parse_command,
    };
    use crate::control_json::Json;
    // The control-HTTP transport pins (leg 176 — the charter P1 control
    // plane, D184): the Streamable HTTP transport's round-trips.
    use crate::control_http::ControlHttpListener;
    // The WebDriver endpoint pins (leg 168 — the charter P1 control
    // plane, D49/D176): the router vectors + the transport round-trips.
    use crate::webdriver::{WdRoute, WdSessionStore, WebDriverListener, classify, handle_request};
    use crate::webdriver_http::{HttpParse, HttpRequest, parse_request as parse_http_request};

    #[test]
    fn should_fail_fast_when_the_html_file_cannot_be_read() {
        // The page is resolved before the event loop starts (D36), so a
        // missing file fails deterministically without a display.
        let err = run(
            None,
            Some(Path::new("/nonexistent/rowser-page.html")),
            None,
            0.0,
            false,
            false,
            false,
            false,
            None,
            false,
            None,
            None,
        )
        .expect_err("a missing HTML file must fail the run");
        assert!(matches!(err, WindowError::Read(_)), "got {err:?}");
    }

    #[test]
    fn should_resolve_the_embedded_default_page_when_no_html_is_given() {
        // Leg 42 (D50): the windowed entry presents the embedded start
        // page through the real content pipeline when no HTML file is
        // given — the D36-recorded "deliberate default-render switch".
        // The page is scrollable (taller than the gate canvas) and
        // rasterizes at the D24 gate canvas size.
        let (page, scroll, framebuffer) =
            resolve_initial_page(None, 0.0).expect("the embedded default page must resolve");
        assert!(
            page.content_height() > SAMPLE_HEIGHT as f32,
            "the default page must be taller than the canvas (content height {})",
            page.content_height()
        );
        assert_eq!(scroll.offset(), 0.0);
        assert_eq!(
            (framebuffer.width(), framebuffer.height()),
            (SAMPLE_WIDTH, SAMPLE_HEIGHT)
        );
    }

    #[test]
    fn should_clamp_the_initial_scroll_on_the_default_page() {
        // The default page is a real content page: its initial scroll
        // clamps to the scrollable range exactly like a file page (D37).
        let (_, scroll, _) =
            resolve_initial_page(None, 100_000.0).expect("the embedded default page must resolve");
        assert!(
            scroll.offset() < 100_000.0,
            "an out-of-range initial scroll must clamp (got {})",
            scroll.offset()
        );
        assert_eq!(scroll.offset(), scroll.max_offset());
    }

    /// Builds a windowed app over `html` at the fixed canvas (no GPU,
    /// no window): the click path drives the same state the event loop
    /// would (leg 21).
    fn app_over(html: &str) -> WindowApp {
        app_over_with(html, None, None, BTreeMap::new())
    }

    /// Builds a windowed app with an optional document URL (the storage
    /// origin source, D79), an optional profile store, and an optional
    /// session map — the storage-chain test shape (leg 71).
    fn app_over_with(
        html: &str,
        url: Option<&Url>,
        storage: Option<Storage>,
        session: BTreeMap<String, Vec<(String, String)>>,
    ) -> WindowApp {
        app_over_with_navigation(html, url, storage, session, None, None)
    }

    /// Builds a windowed app with an optional navigation surface injected
    /// **before** the script surface builds (the D133 G1 shape — the
    /// page-load external-script fetch rides the mock's canned bodies;
    /// [`app_navigating`] injects the navigation after the build, so its
    /// page-load pass never sees it) and an optional base URL.
    fn app_over_with_navigation(
        html: &str,
        url: Option<&Url>,
        storage: Option<Storage>,
        session: BTreeMap<String, Vec<(String, String)>>,
        navigation: Option<Navigation>,
        base_url: Option<Url>,
    ) -> WindowApp {
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let page = content::build(html, SAMPLE_WIDTH, &text).expect("the pipeline must not fail");
        let scroll = ScrollState::new(page.content_height(), SAMPLE_HEIGHT as f32);
        let framebuffer = content::raster(&page, 0.0, SAMPLE_WIDTH, SAMPLE_HEIGHT);
        let mut storage = storage;
        let mut session = session;
        let mut navigation = navigation;
        let (script, bound_origin, cookie_host, realm_signature) = build_script_surface(
            page.document(),
            "the test page",
            url,
            navigation.as_mut(),
            &mut storage,
            &mut session,
        )
        .expect("the script surface builds");
        WindowApp {
            deadline: None,
            failure: None,
            window: None,
            window_id: None,
            renderer: None,
            degraded: false,
            page: Some(page),
            script: Some(script),
            script_epoch: Instant::now(),
            realm_signature: Some(realm_signature),
            navigation,
            base_url,
            control: None,
            control_stdio: None,
            control_http: None,
            webdriver: None,
            csp: None,
            csp_report_only: None,
            storage,
            storage_origin: bound_origin,
            session_storage: session,
            cookie_host,
            cookie_path: None,
            cookies_saved_revision: 0,
            downloads_dir: None,
            ws_connector: None,
            ws_sessions: Vec::new(),
            media_host: media::MediaHostState::new(),
            audio_sink: None,
            scroll,
            focus: FocusState::new(),
            form: FormState::new(),
            cursor: None,
            surface: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
            canvas: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
            band_height: 0,
            theme: chrome::Theme::default(),
            tabs: vec![Tab::empty()],
            active_tab: 0,
            omnibox_focused: false,
            omnibox_text: String::new(),
            omnibox_suggestions: Vec::new(),
            omnibox_selected: None,
            context_menu: None,
            crash_probe: None,
            framebuffer,
            // D138: the fixture pages are never the internal history
            // listing — the form intercept stays off.
            history_page: false,
            // D140: likewise for the internal bookmark listing.
            bookmarks_page: false,
            // D144: likewise for the internal download shelf.
            downloads_page: false,
            // D160: likewise for the internal settings page.
            settings_page: false,
            // D145: the fixture pages never carry a presented query.
            presented_query: None,
        }
    }

    #[test]
    fn should_focus_a_link_clicked_at_its_fragment() {
        // The ring fixture's shape: div margin 20 wrapping an anchor
        // "AB" — the run's fragment is (20, 20, 17.6, 16.0) at the
        // document origin; the surface maps 1:1 at scroll 0.
        let html = "<style>div { margin: 20px }</style><div><a href=\"basic.html\">AB</a></div>";
        let mut app = app_over(html);
        // Click inside the anchor's fragment: it focuses and the ring
        // paints into the re-presented framebuffer.
        app.cursor = Some(PhysicalPosition::new(25.0, 28.0));
        app.apply_click();
        assert!(
            app.focus.focused().is_some(),
            "the clicked link focuses (path {:?})",
            app.focus.focused()
        );
        let ring = Color::new(0, 95, 204, 255);
        assert_eq!(
            app.framebuffer.pixel(19, 19),
            Some(ring),
            "the ring's top strip reaches the framebuffer"
        );
        // Click far from any fragment: focus clears and the ring goes.
        app.cursor = Some(PhysicalPosition::new(500.0, 300.0));
        app.apply_click();
        assert_eq!(app.focus.focused(), None, "a miss blurs");
        assert_eq!(app.framebuffer.pixel(19, 19), Some(Color::WHITE));
    }

    // --- The chrome band (leg 148, D156) ------------------------------------
    //
    // The windowed presentation composites the chrome band over the top of
    // the window: the band rows carry the band color, the page viewport is
    // the surface minus the band, and a click inside the band is inert
    // chrome. The test helpers ride a zero band by default — these pins set
    // the production band height explicitly (the injection-seam shape).

    #[test]
    fn should_composite_the_band_into_the_presented_frame() {
        let html = "<style>div { margin: 20px; background: #eef; width: 100px; height: 40px }</style>\
                    <div></div>";
        let mut app = app_over(html);
        app.band_height = chrome::BAND_HEIGHT_PX;
        app.apply_resize(640, 360);
        assert_eq!(
            app.canvas,
            (640, 360 - chrome::BAND_HEIGHT_PX),
            "the canvas is the surface minus the band"
        );
        // The shared presentation tail (the scroll/focus/repaint path)
        // re-rasterizes with the band too — the pin rides both paths.
        app.present();
        let band = chrome::band_color(chrome::Theme::Light);
        // The band's top row left of the omnibox (leg 150, D158 — the
        // box stretches across the band's middle; the margins + the nav
        // controls' columns stay band).
        assert_eq!(
            app.framebuffer.pixel(26, 5),
            Some(band),
            "the band's top rows (left of the omnibox)"
        );
        assert_eq!(
            app.framebuffer.pixel(300, 27),
            Some(band),
            "the band's last row"
        );
        // The fragment (20, 20, 100, 40) rides 28 px below the document
        // origin: its background box lands at (20, 48).
        assert_eq!(
            app.framebuffer.pixel(50, 53),
            Some(Color::new(238, 238, 255, 255)),
            "the fragment rides below the band"
        );
        assert_eq!(
            app.framebuffer.pixel(300, 300),
            Some(Color::WHITE),
            "the page background below the fragment"
        );
    }

    #[test]
    fn should_paint_the_band_and_the_arrows_in_the_window_theme() {
        // The theme consumer (leg 153, D161 — features.md C11): the
        // window's theme rides the band's color + the nav arrows'
        // colors at every paint. The dark theme lightens the arrows so
        // they stay readable over the dark band; the light theme keeps
        // the D156/D157 palette (the guard).
        let mut app = app_over("<b>START</b>");
        app.band_height = chrome::BAND_HEIGHT_PX;
        app.apply_resize(640, 360);
        // The dark theme: the band + the (disabled) arrows ride the
        // dark palette. The shared presentation tail re-rasterizes
        // (the apply_resize path keeps the canvas — the pin rides
        // `present`).
        app.theme = chrome::Theme::Dark;
        app.present();
        assert_eq!(
            app.framebuffer.pixel(26, 5),
            Some(chrome::band_color(chrome::Theme::Dark)),
            "the dark band rides"
        );
        assert_eq!(
            app.framebuffer.pixel(14, 14),
            Some(chrome::nav_arrow_disabled(chrome::Theme::Dark)),
            "the disabled arrow rides the dark disabled color"
        );
        // The light theme keeps the light palette.
        app.theme = chrome::Theme::Light;
        app.present();
        assert_eq!(
            app.framebuffer.pixel(26, 5),
            Some(chrome::band_color(chrome::Theme::Light)),
            "the light band rides"
        );
    }

    #[test]
    fn should_ignore_a_click_inside_the_band() {
        // The band carries the nav controls (D157): a click inside the
        // band resolves onto the nav buttons (the back/forward rects);
        // a click in the band's gap stays inert (no document mapping).
        // A click below the band rides the shifted mapping — the ring
        // fixture's fragment (20, 20, 17.6, 16.0).
        let html = "<style>div { margin: 20px }</style><div><a href=\"basic.html\">AB</a></div>";
        let mut app = app_over(html);
        app.band_height = chrome::BAND_HEIGHT_PX;
        app.apply_resize(640, 360);
        // (25, 10) rides the gap between the nav buttons — inert.
        app.cursor = Some(PhysicalPosition::new(25.0, 10.0));
        app.apply_click();
        assert_eq!(app.focus.focused(), None, "a band gap click is inert");
        // The fragment's document rows (20, 36) ride at window rows
        // (48, 64): the click at (25, 53) hits the link.
        app.cursor = Some(PhysicalPosition::new(25.0, 53.0));
        app.apply_click();
        assert!(
            app.focus.focused().is_some(),
            "the click below the band hits the fragment"
        );
    }

    // --- The nav controls (leg 149, D157) -----------------------------------
    //
    // The band's first consumer: the back/forward buttons ride the
    // session stack. The stack pins inject the stack state explicitly
    // (the D156 injection-seam shape — the run()-level seeding rides the
    // windowed smoke + the review; the helper apps start empty).

    /// Seeds the session stack over the given URLs (the back/forward test
    /// shape — leg 149, D157): the cursor rides `index`.
    fn seed_session_stack(app: &mut WindowApp, urls: &[&str], index: usize) {
        app.tabs[0].session_stack = urls
            .iter()
            .map(|url| Url::parse(url).expect("the test URLs parse"))
            .collect();
        app.tabs[0].session_index = index;
    }

    #[test]
    fn should_navigate_back_to_the_previous_url_on_a_back_button_click() {
        let (mock, captured) = NavMock::new(&[
            ("http://a.test/", "<b>BACK-A</b>"),
            ("http://b.test/", "<b>FORWARD-B</b>"),
        ]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        app.band_height = chrome::BAND_HEIGHT_PX;
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        // The click at the back button's rect rides the cursor → the
        // session cursor moves to entry 0 → the landed entry re-presents.
        app.cursor = Some(PhysicalPosition::new(10.0, 10.0));
        app.apply_click();
        assert_eq!(app.tabs[0].session_index, 0, "the cursor moved back");
        let urls: Vec<String> = {
            let guard = captured.lock().expect("the recorder mutex is not poisoned");
            guard.iter().map(|request| request.0.clone()).collect()
        };
        assert!(
            urls.iter().any(|url| url == "http://a.test/"),
            "the back button re-presented the previous entry: {urls:?}"
        );
        // The presented page is the landed entry's document.
        let text = app.page.as_ref().map(|page| document_text(page.document()));
        assert_eq!(text.as_deref(), Some("BACK-A"), "the landed entry presents");
    }

    #[test]
    fn should_navigate_forward_on_a_forward_button_click() {
        let (mock, captured) = NavMock::new(&[
            ("http://a.test/", "<b>BACK-A</b>"),
            ("http://b.test/", "<b>FORWARD-B</b>"),
        ]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        app.band_height = chrome::BAND_HEIGHT_PX;
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 0);
        // The click at the forward button's rect (35, 10) → the cursor
        // moves to entry 1 → the landed entry re-presents.
        app.cursor = Some(PhysicalPosition::new(35.0, 10.0));
        app.apply_click();
        assert_eq!(app.tabs[0].session_index, 1, "the cursor moved forward");
        let urls: Vec<String> = {
            let guard = captured.lock().expect("the recorder mutex is not poisoned");
            guard.iter().map(|request| request.0.clone()).collect()
        };
        assert!(
            urls.iter().any(|url| url == "http://b.test/"),
            "the forward button re-presented the next entry: {urls:?}"
        );
        let text = app.page.as_ref().map(|page| document_text(page.document()));
        assert_eq!(
            text.as_deref(),
            Some("FORWARD-B"),
            "the landed entry presents"
        );
    }

    #[test]
    fn should_truncate_the_forward_entries_on_a_fresh_navigation_after_back() {
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        seed_session_stack(
            &mut app,
            &["http://a.test/", "http://b.test/", "http://c.test/"],
            1,
        );
        // A fresh navigation (the D137 convergence shape) pushes the new
        // URL + truncates the forward entries (the D94 browser shape).
        app.apply_navigated_result(navigation_result_with_headers(&[]));
        let stack: Vec<String> = app.tabs[0]
            .session_stack
            .iter()
            .map(|url| url.to_string())
            .collect();
        assert_eq!(
            stack,
            vec!["http://a.test/", "http://b.test/", "http://nav.test/"],
            "the fresh navigation truncates the forward entries + pushes"
        );
        assert_eq!(
            app.tabs[0].session_index, 2,
            "the cursor rides the pushed entry"
        );
    }

    #[test]
    fn should_not_record_a_visit_for_a_session_move() {
        let (mock, _captured) = NavMock::new(&[("http://a.test/", "<b>BACK-A</b>")]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        app.band_height = chrome::BAND_HEIGHT_PX;
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        // Seed one visit (the D137 shape) — the session move must not add
        // one (the D150 posture: a session move is not a navigation).
        let url_b = Url::parse("http://b.test/").expect("the test URL parses");
        record_history_visit(app.storage.as_ref(), Some(&url_b), None);
        app.cursor = Some(PhysicalPosition::new(10.0, 10.0));
        app.apply_click();
        let visits = app
            .storage
            .as_ref()
            .expect("the store is injected")
            .visits(10)
            .expect("the visits read");
        assert_eq!(
            visits.len(),
            1,
            "the session move records no visit (the D150 posture)"
        );
    }

    #[test]
    fn should_ignore_an_out_of_range_session_move() {
        // The cursor at the stack bottom: the back button is disabled —
        // the click is a silent no-op (the D94 out-of-range posture).
        let (mock, captured) = NavMock::new(&[("http://a.test/", "<b>BACK-A</b>")]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        app.band_height = chrome::BAND_HEIGHT_PX;
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 0);
        app.cursor = Some(PhysicalPosition::new(10.0, 10.0));
        app.apply_click();
        assert_eq!(
            app.tabs[0].session_index, 0,
            "the cursor stays at the bottom"
        );
        let urls: Vec<String> = {
            let guard = captured.lock().expect("the recorder mutex is not poisoned");
            guard.iter().map(|request| request.0.clone()).collect()
        };
        assert!(urls.is_empty(), "no navigation rode the disabled button");
    }

    #[test]
    fn should_keep_the_session_stack_when_a_session_move_fails() {
        // The landed entry's fetch fails (the mock carries no canned
        // response) — the error page presents (the D151 posture) + the
        // session stack keeps its shape (the cursor moved; the stack
        // survives the failure).
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        app.band_height = chrome::BAND_HEIGHT_PX;
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        app.cursor = Some(PhysicalPosition::new(10.0, 10.0));
        app.apply_click();
        assert_eq!(
            app.tabs[0].session_index, 0,
            "the cursor moved over the failed entry"
        );
        assert_eq!(
            app.tabs[0].session_stack.len(),
            2,
            "the stack survives the failure"
        );
        assert!(
            app.base_url.is_none(),
            "the error page carries no URL (the D151 posture)"
        );
    }

    // --- The tab actions (leg 154, D162 — features.md C1's core) -------------

    #[test]
    fn should_open_a_new_tab_and_freeze_the_active_tab() {
        let url = Url::parse("http://a.test/").expect("a valid URL");
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, Some(url));
        app.new_tab();
        assert_eq!(app.tabs.len(), 2, "the strip grew");
        assert_eq!(app.active_tab, 1, "the new tab rides the active slot");
        // The old tab's state froze into its bundle.
        assert!(app.tabs[0].page.is_some(), "the old tab's page froze");
        assert_eq!(
            app.tabs[0].base_url.as_ref().map(Url::to_string),
            Some("http://a.test/".to_owned()),
            "the old tab's URL froze"
        );
        // The new tab presents the default page (no URL — the D50 shape).
        assert!(
            app.base_url.is_none(),
            "the new tab presents the default page"
        );
        assert!(app.page.is_some(), "the new tab's page presents");
        // The active tab's bundle stays empty (its state rides the window).
        assert!(
            app.tabs[1].page.is_none(),
            "the active tab's bundle stays empty"
        );
    }

    #[test]
    fn should_switch_back_to_the_frozen_tab_state() {
        let url = Url::parse("http://a.test/").expect("a valid URL");
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, Some(url));
        app.new_tab();
        app.switch_tab(0);
        assert_eq!(app.active_tab, 0, "the switch landed");
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string),
            Some("http://a.test/".to_owned()),
            "the frozen URL thawed"
        );
        assert!(
            app.script.is_some(),
            "the realm survived the switch (the page-load scripts never re-run)"
        );
        assert!(
            app.tabs[1].page.is_some(),
            "the new tab's state froze into its bundle on the switch away"
        );
        assert!(
            app.tabs[1].base_url.is_none(),
            "the frozen new tab carries the default page (no URL)"
        );
        // A switch onto the active tab is a no-op (the D94 posture).
        app.switch_tab(0);
        assert_eq!(app.active_tab, 0, "the active tab is a no-op");
        // An out-of-range index is a no-op.
        app.switch_tab(5);
        assert_eq!(app.active_tab, 0, "the out-of-range switch is a no-op");
    }

    #[test]
    fn should_close_an_inactive_tab_without_re_presenting() {
        let url = Url::parse("http://a.test/").expect("a valid URL");
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, Some(url));
        app.new_tab(); // tab 1 = default, active 1
        app.switch_tab(0); // back to a.test, active 0
        app.new_tab(); // tab 2 = default, active 2
        // Close the inactive tab 0 (a.test): the window keeps presenting
        // the active tab's state; the active index shifts down.
        app.close_tab(0);
        assert_eq!(app.tabs.len(), 2, "the strip shrank");
        assert_eq!(app.active_tab, 1, "the active index shifted down");
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string),
            None,
            "the presented default page survives the inactive close"
        );
    }

    #[test]
    fn should_close_the_active_tab_onto_its_right_neighbour() {
        let url = Url::parse("http://a.test/").expect("a valid URL");
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, Some(url));
        app.new_tab(); // tab 1 = default, active 1
        // Close the active tab 1: the last tab's closure rides its left
        // neighbour (the browser shape).
        app.close_tab(1);
        assert_eq!(app.tabs.len(), 1, "the strip shrank");
        assert_eq!(app.active_tab, 0, "the closure rode the left neighbour");
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string),
            Some("http://a.test/".to_owned()),
            "the neighbour's state thawed"
        );
    }

    #[test]
    fn should_keep_the_strip_non_empty_when_closing_the_last_tab() {
        let mut app = app_over("<b>START</b>");
        // Close the only tab: the strip never empties — a fresh default
        // tab replaces it.
        app.close_tab(0);
        assert_eq!(app.tabs.len(), 1, "the strip never empties");
        assert_eq!(app.active_tab, 0, "the fresh tab rides the active slot");
        assert!(
            app.base_url.is_none(),
            "the fresh tab presents the default page"
        );
        assert!(app.page.is_some(), "the fresh tab's page presents");
    }

    #[test]
    fn should_gate_the_out_of_range_close_report_and_survive() {
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, None);
        // An out-of-range close reports + survives (the D26 posture).
        app.close_tab(5);
        assert_eq!(app.tabs.len(), 1, "the out-of-range close changed nothing");
        assert_eq!(app.active_tab, 0, "the active tab survived");
    }

    #[test]
    fn should_ride_the_session_stack_per_tab() {
        let (mock, _captured) = NavMock::new(&[("http://nav.test/", "<b>NAV</b>")]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        // Tab 0 navigates: its session stack grows (the D157 shape).
        app.apply_navigated_result(navigation_result_with_headers(&[]));
        assert_eq!(app.tabs[0].session_stack.len(), 1, "tab 0's stack grew");
        app.new_tab();
        assert!(
            app.tabs[1].session_stack.is_empty(),
            "the new tab's stack starts empty"
        );
        app.switch_tab(0);
        assert_eq!(
            app.tabs[0].session_stack.len(),
            1,
            "tab 0's stack survived the switch"
        );
        assert!(
            app.tabs[1].session_stack.is_empty(),
            "the new tab's stack stays empty"
        );
    }

    #[test]
    fn should_label_the_strip_with_the_live_and_frozen_ladders() {
        let url = Url::parse("http://a.test/").expect("a valid URL");
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, Some(url));
        app.new_tab(); // tab 0 frozen (a.test), tab 1 active (default)
        let labels = app.tab_labels();
        assert_eq!(
            labels[0], "http://a.test/",
            "the frozen tab rides its URL (the titleless START page)"
        );
        assert_eq!(
            labels[1], "rowser start",
            "the active tab rides the live ladder (the default page's title)"
        );
        app.switch_tab(0);
        let labels = app.tab_labels();
        assert_eq!(
            labels[0], "http://a.test/",
            "the thawed tab rides the live URL"
        );
        assert_eq!(
            labels[1], "rowser start",
            "the frozen tab rides its bundle's title"
        );
    }

    #[test]
    fn should_drop_the_omnibox_focus_on_a_tab_switch() {
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, None);
        app.new_tab();
        app.focus_omnibox();
        assert!(app.omnibox_focused, "the omnibox took the keyboard");
        app.switch_tab(0);
        assert!(
            !app.omnibox_focused,
            "the switch drops the input focus (the browser shape)"
        );
    }

    #[test]
    fn should_route_the_band_clicks_onto_the_tab_actions() {
        // The click-driven shape: the band's tab-strip targets route onto
        // the actions (the new-tab button opens, a tab body switches, the
        // close zone closes — the D157/D158 consumer pattern extends).
        let mut app = app_over("<b>START</b>");
        app.band_height = chrome::BAND_HEIGHT_PX;
        app.surface = (640, 360);
        // The new-tab button's click (the button rides [616, 636)).
        app.cursor = Some(PhysicalPosition::new(620.0, 14.0));
        app.apply_click();
        assert_eq!(app.tabs.len(), 2, "the new-tab button opened a tab");
        assert_eq!(app.active_tab, 1, "the new tab is active");
        // Tab 0's body click switches back (the tab rides [292, 452)).
        app.cursor = Some(PhysicalPosition::new(300.0, 14.0));
        app.apply_click();
        assert_eq!(app.active_tab, 0, "the tab body switched");
        assert!(app.tabs[1].page.is_some(), "the new tab's state froze");
        // Tab 1's close-zone click closes it (the zone rides [598, 614)).
        app.cursor = Some(PhysicalPosition::new(600.0, 14.0));
        app.apply_click();
        assert_eq!(app.tabs.len(), 1, "the close zone closed the tab");
        assert_eq!(
            app.active_tab, 0,
            "the active tab survived the inactive close"
        );
    }

    // --- The middle-click open (leg 155 — features.md C1's "middle-click
    // open") ------------------------------------------------------------------
    //
    // The middle button resolves the hit run's anchor link and opens it
    // in a new background tab (the browser shape — the presented page
    // never rides a background open). The band + the open suggestion
    // panel stay inert for the middle button; a non-link hit rides no
    // side effect; the download anchor rides the D152 declaration path.

    #[test]
    fn should_open_a_middle_clicked_link_in_a_new_background_tab() {
        // The core shape: the middle click on a link fetches the target
        // and pushes a tab carrying its page — the active tab never
        // switches (the background shape), the presented page survives.
        let (mock, captured) = NavMock::new(&[("http://b.test/", "<b>B</b>")]);
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_middle_click();
        assert_eq!(app.tabs.len(), 2, "the strip grew");
        assert_eq!(app.active_tab, 0, "the background open never switches");
        assert_eq!(
            app.tabs[1].base_url.as_ref().map(Url::to_string),
            Some("http://b.test/".to_owned()),
            "the new tab carries the target URL"
        );
        assert!(
            app.tabs[1].page.is_some(),
            "the new tab's page built at the current canvas"
        );
        // The presented page survives (the background shape).
        assert_eq!(
            document_text(app.page.expect("the presented page must exist").document()),
            "D",
            "the presented page survives the background open"
        );
        // The fetch rode the wire once, to the target.
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the target rode the wire once");
        assert_eq!(requests[0].0, "http://b.test/");
    }

    #[test]
    fn should_label_the_new_tab_by_the_fetched_page_title() {
        // The label ladder's top rung: the fetched page's parse-time
        // title labels the new tab (the D137 visit-title shape).
        let (mock, _captured) = NavMock::new(&[(
            "http://b.test/",
            "<html><head><title>Target Page</title></head><body>T</body></html>",
        )]);
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_middle_click();
        let labels = app.tab_labels();
        assert_eq!(
            labels[1], "Target Page",
            "the fetched title labels the new tab"
        );
    }

    #[test]
    fn should_seed_the_new_tab_session_stack_with_the_target_url() {
        // The D157 entry posture rides the new tab: the session stack
        // seeds at the target URL (the back button stays disabled until
        // the tab navigates).
        let (mock, _captured) = NavMock::new(&[("http://b.test/", "<b>B</b>")]);
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_middle_click();
        assert_eq!(
            app.tabs[1].session_stack.len(),
            1,
            "the stack seeds one entry"
        );
        assert_eq!(
            app.tabs[1].session_stack[0].to_string(),
            "http://b.test/",
            "the seed is the target URL"
        );
        assert_eq!(
            app.tabs[1].session_index, 0,
            "the cursor rides the seed (the back button stays disabled)"
        );
    }

    #[test]
    fn should_ignore_a_middle_click_off_a_link() {
        // A non-link hit rides no side effect (the recorded v0 posture —
        // the focus/toggle/dispatch ride the left button).
        let (mock, captured) = NavMock::new(&[]);
        let mut app = app_navigating(
            "<b>START</b>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_middle_click();
        assert_eq!(app.tabs.len(), 1, "the non-link hit opens no tab");
        assert!(
            recorded(&captured).is_empty(),
            "the non-link hit fetches nothing"
        );
    }

    #[test]
    fn should_ignore_a_middle_click_without_a_cursor() {
        // The no-cursor guard (the apply_click sibling shape).
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            NavMock::new(&[]).0,
            None,
        );
        app.cursor = None;
        app.apply_middle_click();
        assert_eq!(app.tabs.len(), 1, "the cursor-less click opens no tab");
    }

    #[test]
    fn should_keep_the_band_inert_for_a_middle_click() {
        // The band is inert chrome for the middle button (the recorded
        // v0 posture — the band consumers ride the left button): the
        // back button's rect never rides.
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, None);
        app.band_height = chrome::BAND_HEIGHT_PX;
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        // The back button's rect (the D157 geometry — [4, 24) at the band).
        app.cursor = Some(PhysicalPosition::new(10.0, 10.0));
        app.apply_middle_click();
        assert_eq!(app.tabs.len(), 1, "the band rides no tab open");
        assert_eq!(
            app.tabs[0].session_index, 1,
            "the back button never rode for the middle button"
        );
    }

    #[test]
    fn should_ignore_a_middle_click_without_a_navigation_surface() {
        // The D68 posture: without a navigation surface the open is a
        // silent no-op (a file-based page never reports for links it
        // cannot follow).
        let mut app = app_over("<body><a href=\"http://b.test/\">D</a></body>");
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_middle_click();
        assert_eq!(
            app.tabs.len(),
            1,
            "the surface-less open rides no tab (silent)"
        );
    }

    #[test]
    fn should_resolve_a_relative_href_against_the_base_url() {
        // The D68 resolution shape rides the open: the href resolves
        // against the presented page's base URL before the fetch.
        let (mock, captured) = NavMock::new(&[("http://nav.test/b.html", "<b>REL</b>")]);
        let mut app = app_navigating(
            "<body><a href=\"b.html\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_middle_click();
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the resolved target rode the wire once");
        assert_eq!(
            requests[0].0, "http://nav.test/b.html",
            "the href resolved against the base URL"
        );
    }

    #[test]
    fn should_ignore_a_middle_click_when_the_target_fetch_fails() {
        // The failed-fetch posture: the report rides, the strip stays
        // put (the D26 posture — the background tab's error page rides
        // a recorded refinement).
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            NavMock::new(&[]).0,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_middle_click();
        assert_eq!(app.tabs.len(), 1, "the failed fetch keeps the strip put");
        assert_eq!(app.active_tab, 0, "the active tab survived");
    }

    #[test]
    fn should_ride_the_download_for_a_middle_clicked_download_anchor() {
        // The D152 declaration shape rides the middle button: an anchor
        // carrying `download` rides the download path instead of the tab
        // open. The test shape carries no downloads directory (the
        // FS-free unit posture), so the gate fires before the manager:
        // the navigation surface never fetches, no tab opens, no row
        // lands.
        let (mock, captured) = NavMock::new(&[("http://dl.test/file.bin", "<b>FILE</b>")]);
        let mut app = app_navigating(
            "<body><a href=\"http://dl.test/file.bin\" download=\"file.bin\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_middle_click();
        assert!(
            recorded(&captured).is_empty(),
            "the download path never fetches through the navigation surface"
        );
        assert_eq!(app.tabs.len(), 1, "the download anchor opens no tab");
        assert!(
            app.storage
                .as_ref()
                .expect("the injected store must be present")
                .downloads(10)
                .expect("the listing must land")
                .is_empty(),
            "the directory-less gate records no row"
        );
    }

    #[test]
    fn should_drop_the_omnibox_focus_for_a_middle_click_on_the_page() {
        // The D158 sibling shape: a middle click on the page region
        // drops the omnibox focus (the address bar never survives a
        // click away from it).
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            NavMock::new(&[]).0,
            None,
        );
        focus_omnibox_for_test(&mut app);
        // The page region below the panel (the miss — no link at the
        // point).
        app.cursor = Some(PhysicalPosition::new(300.0, 200.0));
        app.apply_middle_click();
        assert!(
            !app.omnibox_focused,
            "the page-region middle click drops the focus"
        );
        assert_eq!(app.tabs.len(), 1, "the miss opens no tab");
    }

    #[test]
    fn should_keep_the_suggestion_panel_inert_for_a_middle_click_on_a_row() {
        // The panel intercepts inertly for the middle button (the row
        // navigation rides the left button — the D159 shape): the focus
        // + the panel survive, no navigation rides, no tab opens.
        let (mock, captured) = NavMock::new(&[]);
        let mut app = app_navigating(
            "<b>START</b>",
            mock,
            Some(Url::parse("http://example.test/").expect("the test URL parses")),
        );
        seed_visit(
            app.storage.as_ref().expect("the store is injected"),
            "http://example.test/c",
            "example.test",
            None,
            1000,
        );
        focus_omnibox_for_test(&mut app);
        assert!(
            !app.omnibox_suggestions.is_empty(),
            "the panel rides over the seeded visit"
        );
        // Row 0 tiles y 28..44 (the D159 geometry); the middle click
        // rides the row's interior.
        app.cursor = Some(PhysicalPosition::new(300.0, 36.0));
        app.apply_middle_click();
        assert!(
            app.omnibox_focused,
            "the row's middle click keeps the focus"
        );
        assert!(
            recorded(&captured).is_empty(),
            "the row never navigates for the middle button"
        );
        assert_eq!(app.tabs.len(), 1, "the row opens no tab");
    }

    #[test]
    fn should_paint_the_nav_buttons_from_the_session_stack_state() {
        let mut app = app_over("<b>AB</b>");
        app.band_height = chrome::BAND_HEIGHT_PX;
        app.apply_resize(640, 360);
        // The empty stack: both buttons disabled (the light arrows).
        app.present();
        assert_eq!(
            app.framebuffer.pixel(14, 14),
            Some(chrome::nav_arrow_disabled(chrome::Theme::Light)),
            "the empty stack disables the back button"
        );
        assert_eq!(
            app.framebuffer.pixel(38, 14),
            Some(chrome::nav_arrow_disabled(chrome::Theme::Light)),
            "the empty stack disables the forward button"
        );
        // The seeded stack at index 1: back enabled, forward disabled.
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        app.present();
        assert_eq!(
            app.framebuffer.pixel(14, 14),
            Some(chrome::nav_arrow_enabled(chrome::Theme::Light)),
            "the cursor past the bottom enables the back button"
        );
        assert_eq!(
            app.framebuffer.pixel(38, 14),
            Some(chrome::nav_arrow_disabled(chrome::Theme::Light)),
            "the top entry disables the forward button"
        );
    }

    #[test]
    fn should_clamp_the_scroll_to_the_band_shrunk_viewport() {
        // The scroll viewport is the surface minus the band (D156): the
        // D37 clamp ranges over the page viewport only.
        let html = "<style>body { margin: 0 } div { width: 640px; height: 200px; background: #cdf }</style>\
                    <div></div><div></div><div></div><div></div>";
        let mut app = app_over(html);
        app.band_height = chrome::BAND_HEIGHT_PX;
        app.apply_resize(640, 360);
        // Content 800 px; viewport 360 - 28 = 332 -> max offset 468 (the
        // band-less clamp would ride 440).
        app.scroll.scroll_to(1000.0);
        assert_eq!(
            app.scroll.offset(),
            468.0,
            "the clamp ranges over the band-shrunk viewport"
        );
    }

    #[test]
    fn should_keep_the_band_across_a_resize() {
        let html = "<style>div { margin: 20px; background: #eef; width: 100px; height: 40px }</style>\
                    <div></div>";
        let mut app = app_over(html);
        app.band_height = chrome::BAND_HEIGHT_PX;
        app.apply_resize(800, 600);
        assert_eq!(app.surface, (800, 600));
        assert_eq!(
            app.canvas,
            (800, 600 - chrome::BAND_HEIGHT_PX),
            "the canvas tracks the surface minus the band"
        );
        let band = chrome::band_color(chrome::Theme::Light);
        assert_eq!(
            app.framebuffer.pixel(0, 0),
            Some(band),
            "the band's top-left rides"
        );
        assert_eq!(
            app.framebuffer.pixel(400, 27),
            Some(band),
            "the band's last row rides"
        );
    }

    #[test]
    fn should_treat_a_band_eaten_resize_as_degenerate() {
        // A resize to a height at or below the band carries no page
        // extent — the D48 degenerate posture extends (the last frame
        // keeps, the canvas keeps its geometry).
        let html = "<style>div { margin: 20px; background: #eef; width: 100px; height: 40px }</style>\
                    <div></div>";
        let mut app = app_over(html);
        app.band_height = chrome::BAND_HEIGHT_PX;
        app.apply_resize(640, 360);
        let last = app.framebuffer.as_raw().to_vec();
        app.apply_resize(640, 20);
        assert_eq!(app.surface, (640, 20));
        assert_eq!(
            app.canvas,
            (640, 360 - chrome::BAND_HEIGHT_PX),
            "the canvas keeps the last page geometry"
        );
        assert_eq!(
            app.framebuffer.as_raw(),
            last.as_slice(),
            "the last frame keeps"
        );
    }

    #[test]
    fn should_ignore_clicks_without_a_cursor_position_or_page() {
        // A press before any CursorMoved (or on the placeholder) is a
        // no-op, not a panic.
        let mut app = app_over("<div><a href=\"x\">AB</a></div>");
        app.apply_click();
        assert_eq!(app.focus.focused(), None, "no cursor position: no hit");
        app.cursor = Some(PhysicalPosition::new(5.0, 5.0));
        app.surface = (0, 0);
        app.apply_click();
        assert_eq!(app.focus.focused(), None, "degenerate surface: no hit");
    }

    // --- The context menu (leg 156 — features.md C12's v0 shape) -------------
    //
    // The right button opens (or replaces) the context menu at the
    // cursor — the item vocabulary rides the hit target (the link items
    // from the hit run's anchor identity — the D68/D144 extraction;
    // the page items from the active tab's session stack — the D162
    // per-tab shape). Every click/key/scroll/resize/tab mutation
    // dismisses the menu; the row actions ride the established surfaces
    // (the D163 background open + the D157 session body + the D152
    // download declaration).

    #[test]
    fn should_open_the_context_menu_on_a_right_click_over_a_link() {
        // The core shape: the right click on a link opens the menu with
        // the link's open-in-new-tab item (the empty session stack
        // carries no page items).
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            NavMock::new(&[]).0,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        let menu = app.context_menu.clone().expect("the menu opens");
        assert_eq!(menu.items.len(), 1, "the link item is the only one");
        assert_eq!(menu.items[0].label, "Open Link In New Tab");
        assert_eq!(
            menu.items[0].action,
            chrome::ContextMenuAction::OpenLinkInNewTab("http://b.test/".to_owned())
        );
        // The panel anchors at the cursor (the clamp rides inside).
        assert_eq!(menu.rect.x, 2, "the panel anchors at the cursor");
        assert_eq!(menu.rect.y, 8, "the panel anchors at the cursor");
        assert_eq!(
            menu.rect.width,
            chrome::CONTEXT_MENU_WIDTH,
            "the panel rides the design width"
        );
        assert_eq!(menu.rect.height, 16, "one row tiles the panel");
    }

    #[test]
    fn should_add_the_save_link_item_for_a_download_anchor() {
        // The download anchor carries both link items (the D152
        // declaration shape rides the menu — the browser shape: the open
        // + the save).
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/f.bin\" download=\"f.bin\">D</a></body>",
            NavMock::new(&[]).0,
            None,
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        let menu = app.context_menu.clone().expect("the menu opens");
        assert_eq!(menu.items.len(), 2, "both link items ride");
        assert_eq!(menu.items[1].label, "Save Link");
        assert_eq!(
            menu.items[1].action,
            chrome::ContextMenuAction::SaveLink(
                "http://b.test/f.bin".to_owned(),
                "f.bin".to_owned()
            )
        );
    }

    #[test]
    fn should_offer_back_and_reload_over_the_session_stack() {
        // The page items ride the active tab's session stack (the D162
        // per-tab shape): Back at index > 0, Reload at a non-empty
        // stack.
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, None);
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        let menu = app.context_menu.clone().expect("the menu opens");
        assert_eq!(menu.items.len(), 2, "both page items ride");
        assert_eq!(menu.items[0].label, "Back");
        assert_eq!(menu.items[0].action, chrome::ContextMenuAction::Back);
        assert_eq!(menu.items[1].label, "Reload");
        assert_eq!(menu.items[1].action, chrome::ContextMenuAction::Reload);
    }

    #[test]
    fn should_offer_reload_only_at_the_first_stack_entry() {
        // The disabled-shape posture: Back hides at index 0 (the menu
        // carries actionable items only — the recorded v0 shape).
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, None);
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 0);
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        let menu = app.context_menu.clone().expect("the menu opens");
        assert_eq!(menu.items.len(), 1, "only Reload rides at index 0");
        assert_eq!(menu.items[0].label, "Reload");
    }

    #[test]
    fn should_open_no_menu_for_an_empty_vocabulary() {
        // A non-link hit on a stack-less page carries no items — the
        // empty vocabulary opens no menu.
        let mut app = app_over("<b>START</b>");
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        assert!(
            app.context_menu.is_none(),
            "the empty vocabulary opens no menu"
        );
    }

    #[test]
    fn should_dismiss_an_open_menu_on_a_degenerate_right_click() {
        // The degenerate surface (the D48 class): the panel resolves no
        // rect — an open menu dismisses with it (the right button
        // replaces the menu).
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            NavMock::new(&[]).0,
            None,
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        assert!(app.context_menu.is_some(), "the menu opens first");
        // The too-narrow surface resolves no panel rect.
        app.surface = (100, 360);
        app.apply_right_click();
        assert!(
            app.context_menu.is_none(),
            "the degenerate right click dismisses the open menu"
        );
    }

    #[test]
    fn should_keep_the_band_inert_for_a_right_click() {
        // The band is inert chrome for the right button (the recorded
        // v0 posture — the band consumers ride the left button): the
        // back button's rect never rides the menu even with a
        // non-empty vocabulary.
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, None);
        app.band_height = chrome::BAND_HEIGHT_PX;
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        // The back button's rect (the D157 geometry — [4, 24) at the band).
        app.cursor = Some(PhysicalPosition::new(10.0, 10.0));
        app.apply_right_click();
        assert!(app.context_menu.is_none(), "the band rides no context menu");
    }

    #[test]
    fn should_open_no_menu_without_a_cursor() {
        // The no-cursor guard (the apply_click sibling shape).
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            NavMock::new(&[]).0,
            None,
        );
        app.cursor = None;
        app.apply_right_click();
        assert!(
            app.context_menu.is_none(),
            "the cursor-less press opens no menu"
        );
    }

    #[test]
    fn should_rides_the_open_link_action_onto_a_new_background_tab() {
        // The row action rides the D163 shape: the click on the link
        // item fetches the target + pushes a background tab (the
        // active tab never switches); the menu dismisses with it.
        let (mock, captured) = NavMock::new(&[("http://b.test/", "<b>B</b>")]);
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        let menu = app.context_menu.clone().expect("the menu opens");
        // The row 0's center (the rect anchors at the cursor).
        app.cursor = Some(PhysicalPosition::new(
            menu.rect.x as f64 + 10.0,
            menu.rect.y as f64 + 8.0,
        ));
        app.apply_click();
        assert!(
            app.context_menu.is_none(),
            "the row's click dismisses the menu"
        );
        assert_eq!(app.tabs.len(), 2, "the strip grew");
        assert_eq!(app.active_tab, 0, "the background open never switches");
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the target rode the wire once");
        assert_eq!(requests[0].0, "http://b.test/");
    }

    #[test]
    fn should_rides_the_back_action_onto_the_session_move() {
        // The Back item rides the D157 session body: the cursor moves +
        // the landed entry re-presents (no visit record — the D150/D157
        // posture).
        let (mock, captured) = NavMock::new(&[("http://a.test/", "<b>A</b>")]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        let menu = app.context_menu.clone().expect("the menu opens");
        // The Back row (row 0).
        app.cursor = Some(PhysicalPosition::new(
            menu.rect.x as f64 + 10.0,
            menu.rect.y as f64 + 8.0,
        ));
        app.apply_click();
        assert!(
            app.context_menu.is_none(),
            "the row's click dismisses the menu"
        );
        assert_eq!(
            app.tabs[0].session_index, 0,
            "the cursor moved back one entry"
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the landed entry rode the wire once");
        assert_eq!(requests[0].0, "http://a.test/");
    }

    #[test]
    fn should_rides_the_reload_action_onto_the_current_entry() {
        // The Reload item rides the session re-present at delta 0 (the
        // D157 body — no cursor move, no visit record): the current
        // entry re-fetches, the cursor stays put.
        let (mock, captured) = NavMock::new(&[("http://b.test/", "<b>B</b>")]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        let menu = app.context_menu.clone().expect("the menu opens");
        // The Reload row (row 1).
        app.cursor = Some(PhysicalPosition::new(
            menu.rect.x as f64 + 10.0,
            menu.rect.y as f64 + chrome::CONTEXT_MENU_ROW_HEIGHT as f64 + 8.0,
        ));
        app.apply_click();
        assert!(
            app.context_menu.is_none(),
            "the row's click dismisses the menu"
        );
        assert_eq!(
            app.tabs[0].session_index, 1,
            "the cursor never moved (the reload rides delta 0)"
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the current entry rode the wire once");
        assert_eq!(requests[0].0, "http://b.test/");
    }

    #[test]
    fn should_rides_the_save_link_action_onto_the_download_path() {
        // The Save Link item rides the D152 declaration path: the
        // directory-less gate fires before the manager (the FS-free unit
        // posture — no fetch, no row, the window survives).
        let (mock, captured) = NavMock::new(&[("http://dl.test/file.bin", "<b>FILE</b>")]);
        let mut app = app_navigating(
            "<body><a href=\"http://dl.test/file.bin\" download=\"file.bin\">D</a></body>",
            mock,
            None,
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        let menu = app.context_menu.clone().expect("the menu opens");
        // The Save Link row (row 1).
        app.cursor = Some(PhysicalPosition::new(
            menu.rect.x as f64 + 10.0,
            menu.rect.y as f64 + chrome::CONTEXT_MENU_ROW_HEIGHT as f64 + 8.0,
        ));
        app.apply_click();
        assert!(
            app.context_menu.is_none(),
            "the row's click dismisses the menu"
        );
        assert!(
            recorded(&captured).is_empty(),
            "the directory-less gate fetches nothing"
        );
        assert_eq!(app.tabs.len(), 1, "the download path opens no tab");
        assert!(
            app.storage
                .as_ref()
                .expect("the injected store must be present")
                .downloads(10)
                .expect("the listing must land")
                .is_empty(),
            "the directory-less gate records no row"
        );
    }

    #[test]
    fn should_dismiss_the_menu_on_a_missed_click_without_riding_the_page() {
        // The D159 panel shape extends: a click outside the menu
        // dismisses it; the click is consumed (the page never rides
        // through an open menu).
        let (mock, captured) = NavMock::new(&[]);
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        assert!(app.context_menu.is_some(), "the menu opens first");
        // A far-away point (the miss — outside the panel).
        app.cursor = Some(PhysicalPosition::new(400.0, 300.0));
        app.apply_click();
        assert!(
            app.context_menu.is_none(),
            "the missed click dismisses the menu"
        );
        assert!(
            recorded(&captured).is_empty(),
            "the consumed click fetches nothing"
        );
        assert_eq!(
            document_text(app.page.expect("the presented page must exist").document()),
            "D",
            "the presented page survives the dismissal"
        );
    }

    #[test]
    fn should_dismiss_the_menu_on_escape() {
        // Escape dismisses the menu (the v0 keyboard vocabulary — the
        // row navigation rides a refinement).
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            NavMock::new(&[]).0,
            None,
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        assert!(app.context_menu.is_some(), "the menu opens first");
        app.apply_key(&Key::Named(NamedKey::Escape));
        assert!(app.context_menu.is_none(), "Escape dismisses the menu");
    }

    #[test]
    fn should_dismiss_the_menu_on_scroll() {
        // The scroll dismisses the menu (the browser shape — the menu
        // anchors the window point; the page scrolls beneath it) and
        // rides the dismissal (the scroll intent survives).
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            NavMock::new(&[]).0,
            None,
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        assert!(app.context_menu.is_some(), "the menu opens first");
        app.apply_scroll(ScrollInput::WheelLines(-3.0));
        assert!(app.context_menu.is_none(), "the scroll dismisses the menu");
    }

    #[test]
    fn should_dismiss_the_menu_on_resize() {
        // The resize dismisses the menu (the panel rect anchors the old
        // surface — the D164 posture; the resize re-renders anyway).
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            NavMock::new(&[]).0,
            None,
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        assert!(app.context_menu.is_some(), "the menu opens first");
        app.apply_resize(500, 300);
        assert!(app.context_menu.is_none(), "the resize dismisses the menu");
    }

    #[test]
    fn should_dismiss_the_menu_on_a_middle_click_without_opening_a_tab() {
        // Any click dismisses the menu (the D164 posture): the
        // middle-click open never rides through an open menu.
        let (mock, captured) = NavMock::new(&[("http://b.test/", "<b>B</b>")]);
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        assert!(app.context_menu.is_some(), "the menu opens first");
        // The middle click on the link's point (the D163 shape would
        // open a tab — the menu intercepts).
        app.apply_middle_click();
        assert!(
            app.context_menu.is_none(),
            "the middle click dismisses the menu"
        );
        assert_eq!(app.tabs.len(), 1, "the menu intercepts the tab open");
        assert!(
            recorded(&captured).is_empty(),
            "the menu intercepts the fetch"
        );
    }

    #[test]
    fn should_replace_the_menu_on_a_second_right_click() {
        // The right button replaces the menu (the browser shape): the
        // second open re-anchors the panel at the new cursor. The
        // session stack seeds so the second anchor (off the link) still
        // carries a non-empty vocabulary (the page items).
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            NavMock::new(&[]).0,
            None,
        );
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_right_click();
        let first = app.context_menu.clone().expect("the menu opens").rect;
        app.cursor = Some(PhysicalPosition::new(300.0, 200.0));
        app.apply_right_click();
        let menu = app.context_menu.clone().expect("the menu replaced");
        assert_eq!(menu.rect.x, 300, "the panel re-anchored");
        assert_eq!(menu.rect.y, 200, "the panel re-anchored");
        assert_ne!(menu.rect.x, first.x, "the panel moved");
        assert_eq!(menu.items.len(), 2, "the page items ride the second anchor");
    }

    #[test]
    fn should_dismiss_the_menu_on_a_band_click_and_rides_the_band_action() {
        // The band click dismisses the menu and rides the band action
        // (the browser shape — the tab bar stays live): the new-tab
        // button opens while the menu dismisses.
        let mut app = app_navigating("<b>START</b>", NavMock::new(&[]).0, None);
        app.band_height = chrome::BAND_HEIGHT_PX;
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        // The menu opens over the page region (the stack carries the
        // page items).
        app.cursor = Some(PhysicalPosition::new(300.0, 200.0));
        app.apply_right_click();
        assert!(app.context_menu.is_some(), "the menu opens over the page");
        // The new-tab button's click (the button rides [616, 636)).
        app.cursor = Some(PhysicalPosition::new(620.0, 14.0));
        app.apply_click();
        assert!(
            app.context_menu.is_none(),
            "the band click dismisses the menu"
        );
        assert_eq!(app.tabs.len(), 2, "the band action rode through");
        assert_eq!(app.active_tab, 1, "the new tab is active");
    }

    #[test]
    fn should_drop_the_omnibox_focus_when_the_menu_opens() {
        // The menu's open drops the omnibox focus + the suggestion
        // panel (the browser shape — a click away from the address bar
        // drops the input — the D158/D159 sibling).
        let mut app = app_navigating(
            "<b>START</b>",
            NavMock::new(&[]).0,
            Some(Url::parse("http://example.test/").expect("the test URL parses")),
        );
        // A seeded visit gives the focused panel a row to drop.
        seed_visit(
            app.storage.as_ref().expect("the store is injected"),
            "http://example.test/c",
            "example.test",
            None,
            1000,
        );
        // The stack seeds so the menu's vocabulary stays non-empty
        // (the empty vocabulary opens no menu — the D164 posture).
        seed_session_stack(&mut app, &["http://example.test/"], 0);
        focus_omnibox_for_test(&mut app);
        assert!(app.omnibox_focused, "the focus rides first");
        assert!(
            !app.omnibox_suggestions.is_empty(),
            "the panel rides a row before the open"
        );
        app.cursor = Some(PhysicalPosition::new(300.0, 200.0));
        app.apply_right_click();
        assert!(
            !app.omnibox_focused,
            "the menu's open drops the input focus"
        );
        assert!(
            app.omnibox_suggestions.is_empty(),
            "the suggestion panel drops with the focus"
        );
        assert!(app.context_menu.is_some(), "the menu opened");
    }

    // --- Windowed click→dispatch wiring (leg 52, D60) -------------------------
    //
    // The windowed app owns the page's script surface: the presented page's
    // document hydrates into the realm engine, and a click on a run with an
    // element identity dispatches `click` onto the hydrated realm element
    // (button activation, D43) through the engine's element map.

    #[test]
    fn should_dispatch_a_window_click_to_the_hydrated_element() {
        // The button's value run (D41: a control is a single run over its
        // value — "AB" at the body's pen, 17.6 px wide) dispatches; the
        // trailing bare-text run (no identity) and a miss dispatch nothing.
        let html = "<body><button id=\"b\">AB</button> tail</body>";
        let mut app = app_over(html);
        app.script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate(
                "document.getElementById('b').addEventListener('click', function () { \
                 window.__hits = (window.__hits || 0) + 1; });",
            )
            .expect("the registration evaluates");
        // Click inside the button's value run.
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        // Click the trailing bare-text run ("tail" — unmapped glyphs from
        // ~22.4 px on; no identity — no dispatch).
        app.cursor = Some(PhysicalPosition::new(30.0, 8.0));
        app.apply_click();
        // Click far from every fragment: a miss dispatches nothing.
        app.cursor = Some(PhysicalPosition::new(500.0, 300.0));
        app.apply_click();
        let hits = app
            .script
            .as_mut()
            .expect("the script surface")
            .evaluate("window.__hits")
            .expect("valid source");
        assert_eq!(
            hits,
            rowser_script::ScriptValue::Number(1.0),
            "exactly the button click dispatched"
        );
    }

    #[test]
    fn should_hydrate_the_default_page_without_failing() {
        // D60: the windowed entry hydrates the presented page — the
        // embedded default page (D50) hydrates like any other (its elements
        // carry no listeners; the surface just builds).
        let app = app_over(default_page::HTML);
        assert!(app.script.is_some(), "the script surface builds");
    }

    // --- Inline script execution (leg 65, D73) --------------------------------
    //
    // The page-load script step: the presented page's inline classic
    // scripts execute in document order over the hydrated realm — the
    // D72 RAWTEXT bodies are now run. Report-and-continue: a script's
    // failure reports and the page survives.

    #[test]
    fn should_execute_an_inline_script_when_the_page_loads() {
        // The windowed build path runs the page's inline script — the
        // script's global binding survives into the presented realm.
        let mut app = app_over("<body><script>window.__ran = 6 * 7;</script></body>");
        let ran = app
            .script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate("window.__ran")
            .expect("valid source");
        assert_eq!(
            ran,
            rowser_script::ScriptValue::Number(42.0),
            "the inline script executed at page load"
        );
    }

    #[test]
    fn should_report_a_failing_inline_script_and_keep_the_page() {
        // Report-and-continue (the browser posture): the throwing script
        // reports (the helper logged it); the sibling still runs and the
        // page survives.
        let mut app = app_over(
            "<body><script>throw new Error('boom');</script>\
             <script>window.__after = 1;</script></body>",
        );
        assert!(app.script.is_some(), "the page survived the failure");
        let after = app
            .script
            .as_mut()
            .expect("the script surface")
            .evaluate("window.__after")
            .expect("valid source");
        assert_eq!(
            after,
            rowser_script::ScriptValue::Number(1.0),
            "the sibling script ran despite the failure"
        );
    }

    #[test]
    fn should_leave_an_external_script_unfetched_when_the_page_carries_no_fetch_path() {
        // The D44 re-measure of the pre-G1 skip pin: after D133 (G1) the
        // fetch step owns the outcome — a page carrying neither a base URL
        // nor a navigation surface (the file/default shape) has no fetch
        // path, so the slot stays bodyless and the body never evaluates.
        let mut app = app_over("<body><script src=\"app.js\">window.__no = 1;</script></body>");
        let typeof_no = app
            .script
            .as_mut()
            .expect("the script surface")
            .evaluate("typeof window.__no")
            .expect("valid source");
        assert_eq!(
            typeof_no,
            rowser_script::ScriptValue::String("undefined".to_owned()),
            "the unfetched src script's body never evaluated"
        );
    }

    #[test]
    fn should_fetch_and_execute_an_external_script_in_document_order() {
        // D133 (G1): the page-load path fetches each src slot's body
        // through the navigation client and the pass runs inline +
        // external bodies in document order — a relative src resolves
        // against the page URL (the mock records the request).
        let (mock, captured) =
            NavMock::new(&[("http://entry.test/app.js", "window.__ran = 'external';")]);
        let mut app = app_navigating_at_build(
            "<script src=\"app.js\"></script>\
             <script>window.__ran += ',inline';</script>",
            mock,
            Some(Url::parse("http://entry.test/page").expect("the test url parses")),
        );
        assert_eq!(
            realm_flag(&mut app, "__ran"),
            rowser_script::ScriptValue::String("external,inline".to_owned()),
            "the external body ran first, then the inline sibling"
        );
        let urls: Vec<String> = {
            let guard = captured.lock().expect("the recorder mutex is not poisoned");
            guard.iter().map(|request| request.0.clone()).collect()
        };
        assert!(
            urls.iter().any(|url| url == "http://entry.test/app.js"),
            "the relative src resolved against the page URL: {urls:?}"
        );
    }

    #[test]
    fn should_report_and_continue_when_an_external_script_fetch_fails() {
        // D133 (G1): the mock carries no canned response for app.js —
        // the fetch fails, the slot stays bodyless, and the sibling
        // inline script still runs (report-and-continue — the page
        // survives).
        let (mock, captured) = NavMock::new(&[]);
        let mut app = app_navigating_at_build(
            "<script src=\"app.js\">window.__no = 1;</script>\
             <script>window.__yes = 1;</script>",
            mock,
            Some(Url::parse("http://entry.test/page").expect("the test url parses")),
        );
        let requests: Vec<String> = {
            let guard = captured.lock().expect("the recorder mutex is not poisoned");
            guard.iter().map(|request| request.0.clone()).collect()
        };
        assert!(
            requests.iter().any(|url| url == "http://entry.test/app.js"),
            "the fetch step attempted the src (the mock recorded the request): {requests:?}"
        );
        let typeof_no = app
            .script
            .as_mut()
            .expect("the script surface")
            .evaluate("typeof window.__no")
            .expect("valid source");
        assert_eq!(
            typeof_no,
            rowser_script::ScriptValue::String("undefined".to_owned()),
            "the failed fetch left the slot bodyless (the src element's body is ignored)"
        );
        assert_eq!(
            realm_flag(&mut app, "__yes"),
            rowser_script::ScriptValue::Number(1.0),
            "the sibling ran despite the failure"
        );
        assert!(app.script.is_some(), "the page survived");
    }

    #[test]
    fn should_fetch_an_external_script_after_a_click_navigation() {
        // D133 (G1) — the `apply_navigated_result` call site: page B
        // carries an external script; the click navigation fetches and
        // runs it (the mock serves both pages + the script body).
        let (mock, _captured) = NavMock::new(&[
            (
                "http://nav.test/b.html",
                "<b>BC</b><script src=\"b.js\"></script>",
            ),
            ("http://nav.test/b.js", "window.__from_b = 1;"),
        ]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            realm_flag(&mut app, "__from_b"),
            rowser_script::ScriptValue::Number(1.0),
            "the navigated page's external script ran"
        );
    }

    #[test]
    fn should_dispatch_load_when_the_url_entry_page_loads() {
        // D134 (G7): the URL-entry page-load step dispatches `load` at
        // the window after the script pass — the page's load listener
        // fires before any tick (the testharness.js `on_event(window,
        // 'load', ...)` shape).
        let mut app = app_over(
            "<script>window.addEventListener('load', function () { \
             window.__loaded = 1; });</script>",
        );
        assert_eq!(
            realm_flag(&mut app, "__loaded"),
            rowser_script::ScriptValue::Number(1.0),
            "the load listener fired at page load"
        );
    }

    #[test]
    fn should_dispatch_load_when_a_click_navigation_presents_the_page() {
        // D134 (G7) — the `apply_navigated_result` call site: page B
        // carries a load listener; the click navigation presents it and
        // the dispatch fires.
        let (mock, _captured) = NavMock::new(&[(
            "http://nav.test/b.html",
            "<script>window.addEventListener('load', function () { \
             window.__loaded_b = 1; });</script>",
        )]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            realm_flag(&mut app, "__loaded_b"),
            rowser_script::ScriptValue::Number(1.0),
            "the navigated page's load listener fired"
        );
    }

    #[test]
    fn should_fire_a_timer_scheduled_by_a_load_listener_on_the_next_tick() {
        // D134 (G7) — the testharness.js sequence: the load listener
        // schedules `setTimeout(..., 0)`; the timer fires at the next
        // tick's timer pass (the harness's `all_loaded` step rides it).
        let mut app = app_over(
            "<script>window.addEventListener('load', function () { \
             setTimeout(function () { window.__tick_done = 1; }, 0); });</script>",
        );
        let typeof_done = app
            .script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate("typeof window.__tick_done")
            .expect("valid source");
        assert_eq!(
            typeof_done,
            rowser_script::ScriptValue::String("undefined".to_owned()),
            "the load listener's timer has not fired before any tick"
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__tick_done"),
            rowser_script::ScriptValue::Number(1.0),
            "the due timer fired through the windowed tick"
        );
    }

    // --- The windowed event-loop tick (leg 66, D74) --------------------------
    //
    // The windowed app drives the realm's event loop: the tick advances
    // the virtual clock to wall time, fires due timers, and drains
    // microtasks — report-and-continue (the window survives a failing
    // tick). The page-load pass ends with its own microtask checkpoint.

    #[test]
    fn should_fire_a_timer_scheduled_by_an_inline_script_when_the_tick_reaches_its_delay() {
        // The chain closes end-to-end: the inline script executes at page
        // load (D73) and schedules a timer; the tick's clock advance fires
        // it when the delay elapses (D56's pass).
        let mut app = app_over(
            "<body><script>setTimeout(function () { window.__fired = 1; }, 50);</script></body>",
        );
        app.tick_scripts_at(49);
        let typeof_fired = app
            .script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate("typeof window.__fired")
            .expect("valid source");
        assert_eq!(
            typeof_fired,
            rowser_script::ScriptValue::String("undefined".to_owned()),
            "the timer has not reached its delay yet"
        );
        app.tick_scripts_at(50);
        let fired = app
            .script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate("window.__fired")
            .expect("valid source");
        assert_eq!(
            fired,
            rowser_script::ScriptValue::Number(1.0),
            "the due timer fired through the windowed tick"
        );
    }

    #[test]
    fn should_drain_promise_jobs_at_the_page_load_checkpoint() {
        // The page-load pass ends with the microtask checkpoint (the
        // D73-recorded drain policy, decided here): a promise job the
        // script scheduled runs at page load, before any tick.
        let mut app = app_over(
            "<body><script>Promise.resolve().then(function () { window.__job = 1; });</script></body>",
        );
        let job = app
            .script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate("window.__job")
            .expect("valid source");
        assert_eq!(
            job,
            rowser_script::ScriptValue::Number(1.0),
            "the page-load checkpoint drained the job"
        );
    }

    #[test]
    fn should_report_a_failing_timer_and_keep_the_window() {
        // Report-and-continue (the D26 posture — the window survives):
        // the throwing timer's pass ends (D56 — its entry is consumed),
        // the surviving timer stays queued, and the next tick fires it.
        let mut app = app_over(
            "<body><script>setTimeout(function () { throw new Error('boom'); }, 1); \
             setTimeout(function () { window.__after = 1; }, 1);</script></body>",
        );
        app.tick_scripts_at(1);
        let typeof_after = app
            .script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate("typeof window.__after")
            .expect("valid source");
        assert_eq!(
            typeof_after,
            rowser_script::ScriptValue::String("undefined".to_owned()),
            "the pass stopped at the throwing timer; the survivor stays queued"
        );
        app.tick_scripts_at(1);
        let after = app
            .script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate("window.__after")
            .expect("valid source");
        assert_eq!(
            after,
            rowser_script::ScriptValue::Number(1.0),
            "the next tick fired the survivor — the window survived the failure"
        );
    }

    #[test]
    fn should_arm_the_earliest_of_the_exit_deadline_and_the_next_timer() {
        // The wake computation (pure — realm deadline + epoch): the
        // earliest of the two wakes the loop arms; neither → block on
        // events (the recorded idle posture).
        let mut app = app_over("<body><script>setTimeout(function () {}, 100);</script></body>");
        let epoch = app.script_epoch;
        assert_eq!(
            app.next_wake(),
            Some(epoch + Duration::from_millis(100)),
            "the pending timer's deadline maps through the realm epoch"
        );
        app.deadline = Some(epoch + Duration::from_millis(50));
        assert_eq!(
            app.next_wake(),
            Some(epoch + Duration::from_millis(50)),
            "the earlier exit deadline wins"
        );
        app.deadline = None;
        assert_eq!(
            app.next_wake(),
            Some(epoch + Duration::from_millis(100)),
            "without an exit deadline the timer wake remains"
        );
        let mut idle = app_over("<body><p>AB</p></body>");
        assert_eq!(
            idle.next_wake(),
            None,
            "no timer and no deadline: the loop blocks on events"
        );
        idle.deadline = Some(epoch + Duration::from_millis(30));
        assert_eq!(
            idle.next_wake(),
            Some(epoch + Duration::from_millis(30)),
            "the exit deadline alone arms the wake"
        );
    }

    #[test]
    fn should_reset_the_realm_epoch_when_a_navigation_replaces_the_surface() {
        // A navigation builds a fresh realm (the D59 page-load
        // semantics) — its virtual clock restarts, so the wall-clock
        // origin resets with it (a stale epoch would fire the new page's
        // small-delay timers immediately).
        let (mock, _captured) =
            NavMock::new(&[("http://nav.test/b.html", "<body><p>BC</p></body>")]);
        let mut app = app_navigating(
            "<body><a href=\"b.html\">AB</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").unwrap()),
        );
        let at_construction = app.script_epoch;
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            document_text(app.page.expect("the presented page must exist").document()),
            "BC",
            "the click navigated to page B"
        );
        assert!(
            app.script_epoch > at_construction,
            "the realm epoch reset on re-hydration (the navigation's work sits between the two instants)"
        );
    }

    #[test]
    fn should_navigate_on_a_page_load_location_assign() {
        // The D95 drain: a page-load `location.assign` enqueues during
        // realm construction; the first tick drains it onto the
        // navigation surface (the fresh realm presents itself — the D68
        // posture — and the tick's realm-sync is skipped).
        let (mock, _captured) = NavMock::new(&[
            ("http://nav.test/a.html", "<body><p>AB</p></body>"),
            ("http://nav.test/b.html", "<body><p>BC</p></body>"),
        ]);
        let mut app = app_location_navigating(
            "<body><script>location.assign('b.html');</script><p>AB</p></body>",
            mock,
            Url::parse("http://nav.test/a.html").unwrap(),
        );
        assert!(
            app.has_pending_navigation(),
            "the page-load script enqueued the navigation during construction"
        );
        app.tick_scripts_at(0);
        assert_eq!(
            document_text(
                app.page
                    .as_ref()
                    .expect("the presented page must exist")
                    .document()
            ),
            "BC",
            "the tick drained the navigation to page B"
        );
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string).as_deref(),
            Some("http://nav.test/b.html"),
            "the base URL tracks the navigated document"
        );
        assert!(
            !app.has_pending_navigation(),
            "the slot emptied on the drain (the wake gate stops)"
        );
    }

    #[test]
    fn should_navigate_on_a_timer_location_assign() {
        // The timer fires in `run_due_timers` and the same tick's
        // `drain_navigations` rides the request (the tick order:
        // timers → … → navigation drain).
        let (mock, _captured) = NavMock::new(&[
            ("http://nav.test/a.html", "<body><p>AB</p></body>"),
            ("http://nav.test/b.html", "<body><p>BC</p></body>"),
        ]);
        let mut app = app_location_navigating(
            "<body><script>setTimeout(function () { \
                 location.assign('b.html'); \
             }, 50);</script><p>AB</p></body>",
            mock,
            Url::parse("http://nav.test/a.html").unwrap(),
        );
        assert!(
            !app.has_pending_navigation(),
            "the timer has not fired yet — no request is pending"
        );
        app.tick_scripts_at(100);
        assert_eq!(
            document_text(
                app.page
                    .as_ref()
                    .expect("the presented page must exist")
                    .document()
            ),
            "BC",
            "the timer fired and the same tick drained the navigation"
        );
    }

    #[test]
    fn should_keep_only_the_last_location_navigation_request() {
        // The single last-write-wins slot (the D95 v0 shape): a second
        // navigation request in the same task overwrites the first, so
        // only the last url rides the wire.
        let (mock, captured) = NavMock::new(&[
            ("http://nav.test/a.html", "<body><p>AB</p></body>"),
            ("http://nav.test/first.html", "<body><p>F</p></body>"),
            ("http://nav.test/second.html", "<body><p>S</p></body>"),
        ]);
        let mut app = app_location_navigating(
            "<body><script>location.assign('first.html'); \
                 location.assign('second.html');</script><p>AB</p></body>",
            mock,
            Url::parse("http://nav.test/a.html").unwrap(),
        );
        app.tick_scripts_at(0);
        assert_eq!(
            document_text(
                app.page
                    .as_ref()
                    .expect("the presented page must exist")
                    .document()
            ),
            "S",
            "the last-write-wins slot keeps the second request"
        );
        let requests = recorded(&captured);
        assert_eq!(
            requests.len(),
            1,
            "only the surviving request rode the wire"
        );
        assert_eq!(
            requests[0].0, "http://nav.test/second.html",
            "the second url (not the overwritten first) navigated"
        );
    }

    #[test]
    fn should_present_the_error_page_when_a_link_navigation_fails() {
        // C13 v0 (the D151 shape): a failed link navigation presents
        // the error page over the failed URL — the browser shape (the
        // failure becomes visible; the old page never outlives the
        // attempt). The mock carries no canned response, so the
        // connector fails.
        let (mock, captured) = NavMock::new(&[]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        // The bare anchor at the document origin (the D68 click shape —
        // the probe-settled geometry).
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the attempt rode the wire once");
        assert_eq!(requests[0].0, "http://nav.test/b.html");
        // The error page presents over the old page.
        let page = app.page.as_ref().expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("http://nav.test/b.html"),
            "the failed URL rides the error page: {text:?}"
        );
        assert!(text.contains("ERROR"), "the error band rides: {text:?}");
        // The presentation resets the windowed navigation state (the
        // navigation shape — the old page's URL never survives).
        assert_eq!(app.base_url, None, "the error page carries no base URL");
        // The retry anchor resolves through the absolute-only branch
        // (the D68 shape — the error page has no base URL).
        assert!(
            app.resolve_link_url("http://nav.test/b.html").is_some(),
            "the retry href resolves without a base"
        );
    }

    #[test]
    fn should_record_no_visit_for_the_error_page() {
        // The error presentation records no visit (the D150 restore
        // posture's sibling — an error page is not a navigation; the
        // visits table never grows the failed attempt).
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        let visits = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .visits(10)
            .expect("the visit read must not fail");
        assert!(
            visits.is_empty(),
            "the error page records no visit: {visits:?}"
        );
    }

    #[test]
    fn should_reset_the_listing_state_when_the_error_page_presents() {
        // The error page resets the listing markers + the presented
        // query (the navigation shape — the listing never outlives the
        // failure that replaced it).
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        app.history_page = true;
        app.bookmarks_page = true;
        app.downloads_page = true;
        app.settings_page = true;
        app.presented_query = Some("q".to_owned());
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert!(!app.history_page, "the history marker resets");
        assert!(!app.bookmarks_page, "the bookmark marker resets");
        assert!(!app.downloads_page, "the download marker resets");
        assert!(!app.settings_page, "the settings marker resets");
        assert_eq!(app.presented_query, None, "the presented query resets");
    }

    #[test]
    fn should_present_the_error_page_directly_without_a_navigation_surface() {
        // The direct presentation shape (the D26 posture's sibling —
        // the error page never needs the navigation surface): the
        // listing markers + the query reset, the presentation reports,
        // and the realm builds without a URL binding (the D50 shape).
        let mut app = app_over("<p>AB</p>");
        app.history_page = true;
        app.presented_query = Some("q".to_owned());
        let error = NavError::Net(rowser_net::NetError::Connector(
            "the test failed".to_owned(),
        ));
        let presented =
            app.present_error_page(&Url::parse("http://nav.test/x.html").unwrap(), &error);
        assert!(presented, "the error page presented");
        assert!(!app.history_page, "the history marker resets");
        assert_eq!(app.presented_query, None, "the presented query resets");
        assert_eq!(app.base_url, None, "the error page carries no base URL");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("http://nav.test/x.html"),
            "the failed URL rides the error page: {text:?}"
        );
        assert!(
            text.contains("the test failed"),
            "the reason rides the error page: {text:?}"
        );
    }

    #[test]
    fn should_present_the_error_page_when_a_location_navigation_fails() {
        // C13 v0: a failed `location.assign` presents the error page
        // (the navigation drain's Err arm rides the presentation — the
        // tick skips the realm sync because the realm was replaced).
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = app_location_navigating(
            "<body><script>location.assign('http://unreachable.test/x.html');</script>\
             <p>AB</p></body>",
            mock,
            Url::parse("http://nav.test/a.html").unwrap(),
        );
        app.tick_scripts_at(0);
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("http://unreachable.test/x.html"),
            "the failed URL rides the error page: {text:?}"
        );
        assert_eq!(app.base_url, None, "the error page carries no base URL");
    }

    #[test]
    fn should_present_the_error_page_when_a_form_submission_fails() {
        // C13 v0: a failed form submission presents the error page
        // (the submission's Err arm rides the presentation — the old
        // page never outlives the attempt).
        let (mut app, _captured) = form_app(
            "<body><form action=\"/unreachable\"><input name=\"q\" value=\"x\"></form></body>",
            Some("http://form.test/page"),
            &[],
        );
        // The input's value run (the D39 measure-before-derive shape —
        // the identical search-form geometry).
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Named(NamedKey::Enter));
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("http://form.test/unreachable?q=x"),
            "the failed URL (with the submitted query) rides the error page: {text:?}"
        );
        assert_eq!(app.base_url, None, "the error page carries no base URL");
    }

    #[test]
    fn should_not_fire_the_previous_realm_s_timer_after_a_navigation() {
        // The tick drives the current engine only: the old realm died
        // with its surface (the D59 replacement), and the new page's
        // timer fires at its own delay in the fresh realm.
        let (mock, _captured) = NavMock::new(&[(
            "http://nav.test/b.html",
            "<body><script>setTimeout(function () { window.__new = 1; }, 50);</script></body>",
        )]);
        let mut app = app_navigating(
            "<body><script>setTimeout(function () { window.__old = 1; }, 50);</script>\
             <a href=\"b.html\">AB</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").unwrap()),
        );
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        app.tick_scripts_at(100);
        let typeof_old = app
            .script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate("typeof window.__old")
            .expect("valid source");
        assert_eq!(
            typeof_old,
            rowser_script::ScriptValue::String("undefined".to_owned()),
            "the old realm's timer never fired — its engine is gone"
        );
        let new_fired = app
            .script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate("window.__new")
            .expect("valid source");
        assert_eq!(
            new_fired,
            rowser_script::ScriptValue::Number(1.0),
            "the new page's timer fired at its delay in the fresh realm"
        );
    }

    // --- The fetch glue drain (leg 67, D75) -----------------------------------
    //
    // The tick bridges the realm's async fetch queue to the net stack's
    // synchronous `Client::fetch`: a page `fetch` queues a typed request;
    // the tick's drain step settles it through the navigation surface's
    // client (the cookie jar and redirect policy ride unchanged — D65/D66);
    // the promise's jobs drain at the tick's checkpoint.

    /// Reads `window.__<name>` off the app's script surface.
    fn realm_flag(app: &mut WindowApp, name: &str) -> rowser_script::ScriptValue {
        app.script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate(&format!("window.{name}"))
            .expect("valid source")
    }

    /// Builds a windowed app over `html` with a WebSocket connector (the
    /// D100 test shape — the URL entry shares the production connector;
    /// [`app_over`] carries none, the file/default posture).
    fn app_websocket(html: &str) -> WindowApp {
        let mut app = app_over(html);
        app.ws_connector = Some(Arc::new(SocketConnector::new(bundled_roots())));
        app
    }

    /// Spawns a localhost WebSocket server (the D99 test-server shape).
    /// Each accepted connection: the handshake is ridden for the test
    /// (the 101 response depends on the generated client key — the
    /// server extracts it and answers with the D97 accept), then
    /// `handle` drives the connection; the server thread ends when
    /// `handle` returns `false`. Returns the bound port.
    fn spawn_ws_server(handle: impl Fn(usize, &mut StdTcpStream) -> bool + Send + 'static) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("test server bind");
        let port = listener
            .local_addr()
            .expect("test server local addr")
            .port();
        std::thread::spawn(move || {
            let mut index = 0;
            while let Ok((mut stream, _peer)) = listener.accept() {
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .expect("set read timeout");
                let Some(head) = read_request_head(&mut stream) else {
                    index += 1;
                    continue;
                };
                let Some(key) = extract_client_key_opt(&head) else {
                    index += 1;
                    continue;
                };
                let response = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                    ws_accept_key(&key)
                );
                if stream.write_all(response.as_bytes()).is_err()
                    || stream.flush().is_err()
                    || !handle(index, &mut stream)
                {
                    break;
                }
                index += 1;
            }
        });
        port
    }

    /// Reads one request head (up to the blank line) from the stream.
    fn read_request_head(stream: &mut StdTcpStream) -> Option<Vec<u8>> {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while stream.read(&mut byte).map(|n| n > 0).unwrap_or(false) {
            buf.push(byte[0]);
            if buf.ends_with(b"\r\n\r\n") {
                return Some(buf);
            }
        }
        None
    }

    /// The client key from a request head, or `None`.
    fn extract_client_key_opt(request: &[u8]) -> Option<String> {
        let text = String::from_utf8_lossy(request);
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("Sec-WebSocket-Key: ") {
                return Some(value.trim().to_string());
            }
        }
        None
    }

    /// Reads one WebSocket frame from the stream (the test-server side).
    fn read_ws_frame(stream: &mut StdTcpStream) -> Option<WsFrame> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 256];
        loop {
            match decode_frame(&buf) {
                Ok((frame, _)) => return Some(frame),
                Err(WsError::Incomplete) => {}
                Err(_) => return None,
            }
            match stream.read(&mut chunk) {
                Ok(0) => return None,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => return None,
            }
        }
    }

    /// Ticks until the predicate holds or the deadline passes (the
    /// test-side wait shape — the localhost timing needs a bounded wait,
    /// not a sleep guess; the D99 `pump_until` sibling).
    fn tick_until(app: &mut WindowApp, predicate: impl Fn(&mut WindowApp) -> bool) {
        let start = Instant::now();
        let mut elapsed = 0u64;
        while !predicate(app) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "the tick deadline passed without the predicate"
            );
            app.tick_scripts_at(elapsed);
            elapsed += 10;
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn should_open_a_websocket_and_deliver_a_message_through_onmessage() {
        // The D100 chain end-to-end: the page script constructs the
        // socket, the tick's drain connects it through the D99 transport,
        // the server's text frame rides the pump, and `onmessage` fires
        // with the event data.
        let port = spawn_ws_server(|_index, stream| {
            // Server → client: a text frame.
            let frame = encode_frame(WsOpcode::Text, b"hi", None).unwrap();
            stream.write_all(&frame).ok();
            stream.flush().ok();
            // Hold the connection until the client drops it (the D99
            // lesson: a FIN in the same pump as the frame would race the
            // message delivery).
            let mut byte = [0u8; 1];
            while stream.read(&mut byte).map(|n| n > 0).unwrap_or(false) {}
            false
        });
        let html = format!(
            "<script>var ws = new WebSocket('ws://127.0.0.1:{port}/'); \
             ws.onmessage = function (e) {{ window.__msg = e.data; \
                                        window.__rs = ws.readyState; }};</script>"
        );
        let mut app = app_websocket(&html);
        tick_until(&mut app, |app| {
            matches!(
                realm_flag(app, "__msg"),
                rowser_script::ScriptValue::String(_)
            )
        });
        assert_eq!(
            realm_flag(&mut app, "__msg"),
            rowser_script::ScriptValue::String("hi".to_owned()),
            "the server's text frame rides the pump into `onmessage`"
        );
        assert_eq!(
            realm_flag(&mut app, "__rs"),
            rowser_script::ScriptValue::Number(1.0),
            "the session stays OPEN after the message"
        );
        assert!(
            app.next_wake().is_some(),
            "the live session re-arms the loop's next wake (D100)"
        );
    }

    #[test]
    fn should_deliver_the_open_event_and_the_ready_state() {
        let port = spawn_ws_server(|_index, stream| {
            // Hold the connection until the client drops it.
            let mut byte = [0u8; 1];
            while stream.read(&mut byte).map(|n| n > 0).unwrap_or(false) {}
            false
        });
        let html = format!(
            "<script>var ws = new WebSocket('ws://127.0.0.1:{port}/'); \
             window.__rs0 = ws.readyState; \
             ws.onopen = function (e) {{ \
                 window.__rs = ws.readyState; \
                 window.__this_rs = this.readyState; \
                 window.__type = e.type; \
             }};</script>"
        );
        let mut app = app_websocket(&html);
        tick_until(&mut app, |app| {
            !matches!(
                realm_flag(app, "__type"),
                rowser_script::ScriptValue::Undefined
            )
        });
        assert_eq!(
            realm_flag(&mut app, "__rs0"),
            rowser_script::ScriptValue::Number(0.0),
            "the instance starts CONNECTING"
        );
        assert_eq!(
            realm_flag(&mut app, "__rs"),
            rowser_script::ScriptValue::Number(1.0),
            "the open delivery moves the instance to OPEN"
        );
        assert_eq!(
            realm_flag(&mut app, "__this_rs"),
            rowser_script::ScriptValue::Number(1.0),
            "the handler runs with the instance as `this`"
        );
        assert_eq!(
            realm_flag(&mut app, "__type"),
            rowser_script::ScriptValue::String("open".to_owned())
        );
    }

    #[test]
    fn should_send_and_close_gracefully() {
        let port = spawn_ws_server(|_index, stream| {
            // Client → server: the masked text frame (RFC 6455 §5.3).
            let frame = read_ws_frame(stream).expect("the client's frame");
            assert!(frame.masked, "the client masks (RFC 6455 §5.3)");
            assert_eq!(frame.opcode, WsOpcode::Text);
            assert_eq!(frame.payload, b"hello");
            // Server → client: the close — the handshake completes and
            // `onclose` fires with the echoed status (the D98 posture).
            let close =
                encode_frame(WsOpcode::Close, &build_close_payload(1000, "bye"), None).unwrap();
            stream.write_all(&close).ok();
            stream.flush().ok();
            // Hold until the client drops it (the echo + the FIN ride the
            // hold — the server does not race the delivery).
            let mut byte = [0u8; 1];
            while stream.read(&mut byte).map(|n| n > 0).unwrap_or(false) {}
            false
        });
        let html = format!(
            "<script>var ws = new WebSocket('ws://127.0.0.1:{port}/'); \
             ws.onopen = function () {{ ws.send('hello'); ws.close(1000, 'bye'); }}; \
             ws.onclose = function (e) {{ \
                 window.__closed = e.code + ':' + e.reason + ':' + e.wasClean; \
             }};</script>"
        );
        let mut app = app_websocket(&html);
        tick_until(&mut app, |app| {
            matches!(
                realm_flag(app, "__closed"),
                rowser_script::ScriptValue::String(_)
            )
        });
        assert_eq!(
            realm_flag(&mut app, "__closed"),
            rowser_script::ScriptValue::String("1000:bye:true".to_owned()),
            "the send rode the session and the close handshake completed clean"
        );
        assert!(
            app.ws_sessions.is_empty(),
            "the dead session leaves the list"
        );
    }

    #[test]
    fn should_kill_the_live_sessions_when_the_realm_is_replaced() {
        // D100 + D94: the realm restarts per navigation — the live
        // WebSocket sessions die with it (the recorded refinement: no
        // cross-navigation survival).
        let port = spawn_ws_server(|_index, stream| {
            // Hold until the client drops it (the realm replacement
            // drops the session — the read ends, the server thread ends).
            let mut byte = [0u8; 1];
            while stream.read(&mut byte).map(|n| n > 0).unwrap_or(false) {}
            false
        });
        let (mock, _captured) = NavMock::new(&[("http://nav.test/b.html", "<b>BC</b>")]);
        let mut app = app_navigating(
            &format!(
                "<script>var ws = new WebSocket('ws://127.0.0.1:{port}/');</script>\
                 <a href=\"http://nav.test/b.html\">AB</a>"
            ),
            mock,
            None,
        );
        app.ws_connector = Some(Arc::new(SocketConnector::new(bundled_roots())));
        // Open the session.
        tick_until(&mut app, |app| !app.ws_sessions.is_empty());
        assert_eq!(app.ws_sessions.len(), 1, "the session is live");
        // Navigate — the realm is replaced (the D68 posture).
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert!(
            app.ws_sessions.is_empty(),
            "the realm replacement kills the sessions"
        );
    }

    #[test]
    fn should_fail_the_connection_when_the_page_has_no_client() {
        // The file/default posture (the D76 client-less shape): no
        // connector — the open fails as the browser's error-then-close
        // pairing (1006, not clean).
        let mut app = app_over(
            "<script>var ws = new WebSocket('ws://example.test/'); \
             ws.onerror = function (e) { window.__err = e.type; }; \
             ws.onclose = function (e) { \
                 window.__code = e.code; \
                 window.__clean = e.wasClean; \
             };</script>",
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__err"),
            rowser_script::ScriptValue::String("error".to_owned())
        );
        assert_eq!(
            realm_flag(&mut app, "__code"),
            rowser_script::ScriptValue::Number(1006.0),
            "the failure pairing closes with 1006"
        );
        assert_eq!(
            realm_flag(&mut app, "__clean"),
            rowser_script::ScriptValue::Boolean(false)
        );
        assert!(
            app.ws_sessions.is_empty(),
            "a failed open leaves no session"
        );
    }

    #[test]
    fn should_fail_the_connection_when_the_connect_fails() {
        // The transport failure shape (the D99 taxonomy): the connector
        // refuses — the open fails as the error-then-close pairing.
        let mut app = app_websocket(
            "<script>var ws = new WebSocket('ws://127.0.0.1:1/'); \
             ws.onerror = function () { window.__err = 1; }; \
             ws.onclose = function (e) { window.__code = e.code; };</script>",
        );
        tick_until(&mut app, |app| {
            matches!(
                realm_flag(app, "__code"),
                rowser_script::ScriptValue::Number(_)
            )
        });
        assert_eq!(
            realm_flag(&mut app, "__err"),
            rowser_script::ScriptValue::Number(1.0),
            "the connect failure fires `onerror`"
        );
        assert_eq!(
            realm_flag(&mut app, "__code"),
            rowser_script::ScriptValue::Number(1006.0),
            "the failure pairing closes with 1006"
        );
        assert!(
            app.ws_sessions.is_empty(),
            "the dead session leaves the list"
        );
    }

    #[test]
    fn should_drive_a_page_fetch_through_the_tick() {
        // The chain closes end-to-end: the inline script executes at page
        // load (D73), queues a fetch, and the tick's drain settles it
        // through the navigation surface's client — the promise resolves
        // with the response at the tick's job checkpoint.
        let (mock, captured) = NavMock::new(&[("http://nav.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://nav.test/api').then(function (response) { \
             window.__status = response.status; \
             window.__ok = response.ok; \
             return response.text(); \
             }).then(function (text) { window.__text = text; });</script></body>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        assert_eq!(
            realm_flag(&mut app, "__ok"),
            rowser_script::ScriptValue::Boolean(true)
        );
        assert_eq!(
            realm_flag(&mut app, "__text"),
            rowser_script::ScriptValue::String("API-OK".to_owned())
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "exactly one request rode the client");
        assert_eq!(requests[0].0, "http://nav.test/api");
        assert_eq!(requests[0].2, "GET");
    }

    #[test]
    fn should_ride_a_post_fetch_with_its_body() {
        // The init dict shapes the request the client rides: the method
        // token and the string body reach the wire request (the net
        // stack's automatic Content-Length framing included).
        let (mock, captured) = NavMock::new(&[("http://nav.test/search", "R")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://nav.test/search', \
             { method: 'POST', body: 'q=1' }).then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].2, "POST", "the method rides");
        assert_eq!(requests[0].3, b"q=1".to_vec(), "the body rides");
    }

    #[test]
    fn should_reject_a_fetch_when_the_page_has_no_client() {
        // Fail-closed + visible (the D26 report-and-continue posture):
        // the file/default entries carry no navigation surface (the D68
        // recorded state) — a queued fetch rejects with a network error
        // and the window survives.
        let mut app = app_over(
            "<body><script>fetch('http://nav.test/api').then(function () { \
             window.__resolved = 1; }, function (error) { \
             window.__rejected = error.message; });</script></body>",
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__rejected"),
            rowser_script::ScriptValue::String(
                "the window has no fetch client for this page".to_owned()
            ),
            "the client-less page rejects the fetch"
        );
        assert!(app.script.is_some(), "the window survived the rejection");
    }

    #[test]
    fn should_reject_a_fetch_when_the_connector_fails() {
        // The net stack's failure rides through as the rejection message
        // (the D66 taxonomy as a string); the window survives.
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = app_navigating(
            "<body><script>fetch('http://nav.test/missing').then(function () { \
             window.__resolved = 1; }, function (error) { \
             window.__rejected = error.message; });</script></body>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__resolved"),
            rowser_script::ScriptValue::Undefined,
            "the resolution path never ran"
        );
        match realm_flag(&mut app, "__rejected") {
            rowser_script::ScriptValue::String(message) => assert!(
                message.contains("no canned response"),
                "the connector failure's message rides, got {message:?}"
            ),
            other => panic!("expected a rejection message, got {other:?}"),
        }
        assert!(app.script.is_some(), "the window survived the rejection");
    }

    #[test]
    fn should_arm_a_wake_for_a_residual_fetch_chain() {
        // One drain pass per tick (the recorded v0 posture): a `.then`
        // chain longer than one pass leaves the next link pending — the
        // wake arming sees it and the loop wakes immediately; the next
        // tick's drain settles it and the loop falls back to idle.
        let (mock, captured) =
            NavMock::new(&[("http://nav.test/a", "A"), ("http://nav.test/b", "B")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://nav.test/a') \
             .then(function () { return fetch('http://nav.test/b'); }) \
             .then(function (r) { window.__done = r.status; });</script></body>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__done"),
            rowser_script::ScriptValue::Undefined,
            "the chain's second link waits for the next tick"
        );
        assert!(
            app.next_wake().is_some(),
            "the residual pending fetch arms an immediate wake"
        );
        app.tick_scripts_at(1);
        assert_eq!(
            realm_flag(&mut app, "__done"),
            rowser_script::ScriptValue::Number(200.0),
            "the second tick's drain settled the chain"
        );
        assert_eq!(recorded(&captured).len(), 2, "both requests rode");
        assert!(
            app.next_wake().is_none(),
            "the queue is empty — the loop falls back to idle"
        );
    }

    // --- The realm→layout sync (leg 75, D83) --------------------------------
    //
    // The realm's DOM writes ride the page: the tick's sync step snapshots
    // the realm, compares the canonical signature against the baseline the
    // presented layout represents, and re-lays-out the page from the
    // snapshot on a change (the element map commits with the re-layout —
    // the identity pairing). Report-and-continue throughout (D26/D73).

    /// The first element with `tag` in the document (the snapshot
    /// structure assertion surface — D83).
    fn find_element<'a>(
        document: &'a rowser_dom::Document,
        tag: &str,
    ) -> Option<&'a rowser_dom::Element> {
        fn walk<'a>(node: &'a rowser_dom::Node, tag: &str) -> Option<&'a rowser_dom::Element> {
            match node {
                rowser_dom::Node::Element(element) => {
                    if element.name == tag {
                        return Some(element);
                    }
                    element.children.iter().find_map(|child| walk(child, tag))
                }
                rowser_dom::Node::Text(_)
                | rowser_dom::Node::Doctype(_)
                | rowser_dom::Node::Comment(_) => None,
            }
        }
        document.children.iter().find_map(|node| walk(node, tag))
    }

    /// An element's text content (the descendants' text, document order).
    fn element_text(element: &rowser_dom::Element) -> String {
        fn walk(node: &rowser_dom::Node, out: &mut String) {
            match node {
                rowser_dom::Node::Text(text) => out.push_str(&text.text),
                rowser_dom::Node::Element(element) => {
                    for child in &element.children {
                        walk(child, out);
                    }
                }
                rowser_dom::Node::Doctype(_) | rowser_dom::Node::Comment(_) => {}
            }
        }
        let mut out = String::new();
        for child in &element.children {
            walk(child, &mut out);
        }
        out
    }

    #[test]
    fn should_relay_out_a_page_load_script_dom_write_on_the_first_tick() {
        // D83: the page-load script's DOM write (the append after the
        // hydration — the baseline the presented layout represents) rides
        // the first tick's sync: the page re-lays-out from the realm
        // snapshot and the appended paragraph's ink reaches the page.
        let mut app = app_over(
            "<body><script>var d = document.createElement('p'); \
             d.textContent = 'ABC'; document.body.appendChild(d);</script></body>",
        );
        let before_height = app.page.as_ref().expect("the page exists").content_height();
        assert_eq!(
            before_height, 0.0,
            "the script element contributes no height (the D34 SKIP_TAGS)"
        );
        app.tick_scripts_at(0);
        let page = app.page.as_ref().expect("the page exists");
        assert_eq!(
            page.content_height(),
            16.0,
            "the appended paragraph lays out as one 16 px line"
        );
        let paragraph = find_element(page.document(), "p").expect("the appended p element");
        assert_eq!(
            element_text(paragraph),
            "ABC",
            "the snapshot document carries the appended content"
        );
        // The probe-measured ink (the D39/D44 measure-before-derive
        // discipline): the "ABC" line lays out at the body level — the ink
        // runs x 0–16 and 17–25 at cap height (y 0–8; the AA fringe
        // reaches the 1 px gap at 16 and ends at 25), the line below the
        // cap-height ink stays white.
        let inked = |x: i32, y: i32| {
            app.framebuffer
                .pixel(x, y)
                .is_some_and(|c| c != Color::WHITE)
        };
        assert!(inked(4, 4), "the A ink reaches the framebuffer");
        assert!(inked(20, 4), "the C ink reaches the framebuffer");
        assert!(!inked(16, 4), "the 1 px gap between the runs stands");
        assert!(!inked(25, 4), "the ink ends before the fringe boundary");
        assert!(
            !inked(4, 14),
            "the line below the cap-height ink stays white"
        );
    }

    #[test]
    fn should_keep_the_page_when_the_realm_is_unchanged() {
        // The signature gate: an unchanged realm keeps its signature and
        // the presented page stands (no re-layout, no churn).
        let mut app = app_over("<div>AB</div>");
        let before_height = app.page.as_ref().expect("the page exists").content_height();
        let before_signature = app.realm_signature.clone();
        app.tick_scripts_at(0);
        let page = app.page.as_ref().expect("the page exists");
        assert_eq!(page.content_height(), before_height, "the height stands");
        assert_eq!(app.realm_signature, before_signature, "the baseline stands");
    }

    #[test]
    fn should_reset_interaction_state_when_the_realm_mutates() {
        // D83: a realm mutation re-lays-out the page — the structural
        // change invalidates every run path, so the interaction state
        // resets (the navigation posture, D68: a new document invalidates
        // every path).
        let mut app = app_over("<div><a href=\"basic.html\">AB</a></div>");
        // The div carries no margin: the anchor's fragment is at the
        // document origin (0, 0, 17.6, 16.0) — the D39/D40 geometry.
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert!(
            app.focus.focused().is_some(),
            "the clicked link focuses (the D40 geometry)"
        );
        app.script
            .as_mut()
            .expect("the script surface")
            .evaluate("document.body.appendChild(document.createTextNode('C'))")
            .expect("valid source");
        let before_height = app.page.as_ref().expect("the page exists").content_height();
        app.tick_scripts_at(0);
        assert_eq!(app.focus.focused(), None, "the mutation resets the focus");
        let page = app.page.as_ref().expect("the page exists");
        assert!(
            page.content_height() > before_height,
            "the appended text grows the page ({before_height} -> {})",
            page.content_height()
        );
    }

    #[test]
    fn should_relay_out_a_fetch_handler_dom_write() {
        // The chain's top closes end-to-end: the fetch settles (D75), the
        // handler's DOM write lands, and the same tick's sync re-lays-out
        // the page from the realm snapshot (D83).
        let (mock, _captured) = NavMock::new(&[("http://nav.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://nav.test/api').then(function (r) { \
             return r.text(); }).then(function (text) { \
             var d = document.createElement('div'); \
             d.textContent = 'C' + text; \
             document.body.appendChild(d); });</script></body>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        let page = app.page.as_ref().expect("the page exists");
        let div = find_element(page.document(), "div").expect("the handler's div");
        assert_eq!(
            element_text(div),
            "CAPI-OK",
            "the fetch-driven DOM write reached the snapshot document"
        );
        assert!(
            page.content_height() > 0.0,
            "the written line grew the page"
        );
    }

    #[test]
    fn should_dispatch_a_click_onto_a_script_appended_element() {
        // D83's identity pairing: the snapshot's element map commits with
        // the re-layout, so a click on the appended button's run resolves
        // through the new document-order ids to the realm element (the
        // D60 identity path over the snapshot's ids).
        let mut app = app_over(
            "<body><script>var b = document.createElement('button'); \
             b.textContent = 'A'; \
             b.addEventListener('click', function () { window.__hits = (window.__hits || 0) + 1; }); \
             document.body.appendChild(b);</script></body>",
        );
        app.tick_scripts_at(0);
        // The button's "A" run lays out at the body level (the probe-measured
        // fragment — the D39/D71 measure-before-derive discipline).
        app.cursor = Some(PhysicalPosition::new(4.0, 8.0));
        app.apply_click();
        assert_eq!(
            realm_flag(&mut app, "__hits"),
            rowser_script::ScriptValue::Number(1.0),
            "the click dispatched onto the appended element"
        );
    }

    // --- The cookie save points (leg 72, D80) --------------------------------
    //
    // The jar's save points ride the navigation surface's client: a link
    // navigation, a form submission, and the fetch drain all exchange
    // through the same jar (the D68/D75 rides). The tests drive the two
    // hot save points with a `Set-Cookie`-serving mock and the path-less
    // gate (no cookie path in the test apps — the memory-only degrade).

    #[test]
    fn should_keep_navigated_cookies_in_memory_without_a_cookie_path() {
        // D80: the navigation save point fires — the mock's Set-Cookie
        // lands in the jar (the D68 ride) and the revision gate holds
        // without a cookie path (the write skips; the run survives).
        let (mock, _captured) = NavMock::new_raw(&[(
            "http://nav.test/b.html",
            cookie_response("<b>BC</b>", &["sess=1"]),
        )]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string).as_deref(),
            Some("http://nav.test/b.html"),
            "the click navigated"
        );
        let jar = app
            .navigation
            .as_ref()
            .expect("the navigation surface exists")
            .jar();
        assert_eq!(
            jar.revision(),
            1,
            "the navigated Set-Cookie landed in the jar"
        );
        assert_eq!(
            app.cookies_saved_revision, 0,
            "no cookie path: the save gate skips the write"
        );
    }

    #[test]
    fn should_keep_fetch_cookies_in_memory_through_the_drain() {
        // D80: the fetch-drain save point fires — the drained Set-Cookie
        // lands in the jar and the revision gate holds without a path
        // (the tick's drain must not rewrite a missing file per pass).
        let (mock, _captured) = NavMock::new_raw(&[(
            "http://nav.test/api",
            cookie_response("API-OK", &["sess=1"]),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://nav.test/api');</script></body>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        let jar = app
            .navigation
            .as_ref()
            .expect("the navigation surface exists")
            .jar();
        assert_eq!(
            jar.revision(),
            1,
            "the drained Set-Cookie landed in the jar"
        );
        assert_eq!(
            app.cookies_saved_revision, 0,
            "no cookie path: the save gate skips the write"
        );
    }

    // --- The document.cookie surface (leg 76, D84) ---------------------------
    //
    // The realm-side cookie accessor over the jar: the bind preload
    // carries the jar's visible header (HttpOnly excluded), the setter
    // enqueues raw strings for the drain (the host parses with the D65
    // parser and stores through the script-write guard), and the tick's
    // drain re-pushes the authoritative header. The tests ride the
    // navigation surface's jar (the D66 Set-Cookie ride) and the request
    // recorder (the D71 facts shape).

    #[test]
    fn should_read_the_jar_visible_cookies_when_a_navigated_page_binds() {
        // D84: the navigated page's realm binds with the jar's visible
        // header — the document fetch's Set-Cookie landed in the jar
        // (the D66 ride) and the bind preload carries it (HttpOnly
        // excluded — the script-visibility rule).
        let (mock, _captured) = NavMock::new_raw(&[(
            "http://nav.test/b.html",
            cookie_response(
                "<body><script>window.__c = document.cookie;</script></body>",
                &["sess=abc"],
            ),
        )]);
        let mut app = app_navigating("<body>AB</body>", mock, None);
        app.navigate_to_link("http://nav.test/b.html");
        assert_eq!(
            realm_flag(&mut app, "__c"),
            rowser_script::ScriptValue::String("sess=abc".to_owned()),
            "the page reads the jar's visible cookie at bind"
        );
    }

    #[test]
    fn should_drain_a_page_load_cookie_write_into_the_jar_and_ride_the_next_navigation() {
        // D84: the page-load cookie write drains into the jar (the
        // page-load checkpoint) and the next navigation's request carries
        // it (the jar attaches per host — the D66 ride).
        let (mock, captured) = NavMock::new(&[
            (
                "http://nav.test/b.html",
                "<body><script>document.cookie = 'fromjs=1';</script></body>",
            ),
            ("http://nav.test/c.html", "<b>BC</b>"),
        ]);
        let mut app = app_navigating("<body>AB</body>", mock, None);
        app.navigate_to_link("http://nav.test/b.html");
        app.navigate_to_link("http://nav.test/c.html");
        let facts = recorded(&captured);
        let c_request = facts
            .iter()
            .find(|(url, _, _, _, _, _, _)| url == "http://nav.test/c.html")
            .expect("the c request was recorded");
        assert_eq!(
            c_request.1.as_deref(),
            Some("fromjs=1"),
            "the page-load cookie write rode the next navigation"
        );
    }

    #[test]
    fn should_read_back_a_cookie_write_in_the_same_script() {
        // D84: the optimistic mirror upsert — the read-after-write shape
        // works within the same script execution (the host's drain
        // re-pushes the authoritative header at the next drain point).
        let (mock, _captured) = NavMock::new(&[(
            "http://nav.test/b.html",
            "<body><script>document.cookie = 'x=1'; \
             window.__c = document.cookie;</script></body>",
        )]);
        let mut app = app_navigating("<body>AB</body>", mock, None);
        app.navigate_to_link("http://nav.test/b.html");
        assert_eq!(
            realm_flag(&mut app, "__c"),
            rowser_script::ScriptValue::String("x=1".to_owned())
        );
    }

    #[test]
    fn should_re_push_a_fetch_set_cookie_into_the_mirror_at_the_tick() {
        // D84: the fetch drain's Set-Cookie lands in the jar host-side;
        // the tick's cookie drain re-pushes the jar's visible header
        // into the realm's mirror — the handler (running at the job
        // checkpoint, after the drain) reads the new cookie.
        let (mock, _captured) = NavMock::new_raw(&[
            (
                "http://nav.test/b.html",
                http_response(
                    "<body><script>fetch('http://nav.test/api').then(function () { \
                     window.__c = document.cookie; });</script></body>",
                ),
            ),
            (
                "http://nav.test/api",
                cookie_response("API-OK", &["viafetch=2"]),
            ),
        ]);
        let mut app = app_navigating("<body>AB</body>", mock, None);
        app.navigate_to_link("http://nav.test/b.html");
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__c"),
            rowser_script::ScriptValue::String("viafetch=2".to_owned())
        );
    }

    #[test]
    fn should_block_a_script_write_over_an_http_only_cookie_and_keep_it_out_of_reads() {
        // D84: the HttpOnly rules — the read never sees the HttpOnly
        // cookie (the bind mirror excludes it), and the script write
        // targeting its slot is ignored (the jar's script-write guard);
        // the next request still carries the original (the request
        // header rides HttpOnly — the D66 shape).
        let (mock, captured) = NavMock::new_raw(&[
            (
                "http://nav.test/b.html",
                cookie_response(
                    "<body><script>window.__read = document.cookie; \
                     document.cookie = 'secret=2';</script></body>",
                    &["secret=1; HttpOnly"],
                ),
            ),
            ("http://nav.test/c.html", http_response("<b>BC</b>")),
        ]);
        let mut app = app_navigating("<body>AB</body>", mock, None);
        app.navigate_to_link("http://nav.test/b.html");
        assert_eq!(
            realm_flag(&mut app, "__read"),
            rowser_script::ScriptValue::String(String::new()),
            "the HttpOnly cookie stays out of the script read"
        );
        app.navigate_to_link("http://nav.test/c.html");
        let facts = recorded(&captured);
        let c_request = facts
            .iter()
            .find(|(url, _, _, _, _, _, _)| url == "http://nav.test/c.html")
            .expect("the c request was recorded");
        assert_eq!(
            c_request.1.as_deref(),
            Some("secret=1"),
            "the blocked write left the original HttpOnly cookie standing"
        );
    }

    #[test]
    fn should_drain_a_timer_cookie_write_at_the_tick() {
        // D84: the timer-write shape — the tick's cookie drain applies
        // the queued write (the drain rides after the timer pass), and
        // the next navigation carries it.
        let (mock, captured) = NavMock::new(&[
            (
                "http://nav.test/b.html",
                "<body><script>setTimeout(function () { \
                 document.cookie = 't=1'; }, 0);</script></body>",
            ),
            ("http://nav.test/c.html", "<b>BC</b>"),
        ]);
        let mut app = app_navigating("<body>AB</body>", mock, None);
        app.navigate_to_link("http://nav.test/b.html");
        app.tick_scripts_at(0);
        app.navigate_to_link("http://nav.test/c.html");
        let facts = recorded(&captured);
        let c_request = facts
            .iter()
            .find(|(url, _, _, _, _, _, _)| url == "http://nav.test/c.html")
            .expect("the c request was recorded");
        assert_eq!(
            c_request.1.as_deref(),
            Some("t=1"),
            "the timer-write cookie rode the next navigation"
        );
    }

    #[test]
    fn should_keep_the_cookie_surface_unbound_without_an_origin() {
        // D84: the file/default-page posture — no URL means no cookie
        // binding: the accessor reads "" and writes are inert (no
        // file-origin policy is invented — the D79 rationale extends).
        let mut app = app_over("<body>AB</body>");
        let value = app
            .script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate("document.cookie = 'x=1'; document.cookie")
            .expect("valid source");
        assert_eq!(value, rowser_script::ScriptValue::String(String::new()));
        assert!(
            app.script
                .as_mut()
                .expect("the windowed app owns a script surface")
                .take_cookie_writes()
                .expect("the drain resolves")
                .is_empty(),
            "the unbound write enqueued nothing"
        );
    }

    // --- SameSite enforcement over the drain and the navigations (leg 77,
    // D85): the stored attribute gates the outgoing Cookie header per the
    // page's request site — the drain carries the page as initiator
    // (non-top-level), the link navigation a top-level safe GET, the form
    // POST an unsafe one. The site rule is the v0 host suffix rule (the
    // D84 posture — eTLD+1 is a recorded refinement).

    /// Seeds one cookie into the window's jar (the test-side jar access —
    /// the navigation surface owns the client).
    fn seed_cookie(app: &mut WindowApp, host: &str, header: &str) {
        let cookie = parse_set_cookie(header, 0).expect("the test cookie must parse");
        app.navigation
            .as_mut()
            .expect("the test app must carry a navigation surface")
            .client_mut()
            .jar_mut()
            .insert(host, cookie);
    }

    #[test]
    fn should_not_ride_a_strict_cookie_on_a_cross_site_fetch() {
        // The drain shape: a cross-site fetch never carries the Strict
        // cookie — and the blocked cookie makes the request
        // non-credentialed, so the wildcard ACAO admits (the contrast
        // with D81's `should_block_a_wildcard_allow_origin_once_cookies_ride`,
        // where the riding cookie makes it credentialed).
        let (mock, captured) = NavMock::new_raw(&[(
            "http://api.test/api",
            headered_response("API-OK", &[("Access-Control-Allow-Origin", "*")]),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api').then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        seed_cookie(&mut app, "api.test", "sid=1; SameSite=Strict");
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0),
            "the non-credentialed request rode and the response was visible"
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the request rode the wire");
        assert_eq!(
            requests[0].1, None,
            "the cross-site Strict cookie stayed off the wire"
        );
    }

    #[test]
    fn should_ride_a_lax_cookie_on_a_same_site_fetch() {
        // The same-site shape: `sub.nav.test` is a dot-boundary suffix of
        // the initiating `nav.test` — same site under the v0 rule, so the
        // Lax cookie rides (the credentialed CORS shape admits over the
        // explicit origin + permission).
        let (mock, captured) = NavMock::new_raw(&[(
            "http://sub.nav.test/data",
            headered_response(
                "DATA",
                &[
                    ("Access-Control-Allow-Origin", "http://nav.test"),
                    ("Access-Control-Allow-Credentials", "true"),
                ],
            ),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://sub.nav.test/data').then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        seed_cookie(&mut app, "nav.test", "sid=1; Domain=nav.test; SameSite=Lax");
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0),
            "the credentialed same-site request was visible"
        );
        let requests = recorded(&captured);
        assert_eq!(
            requests[0].1.as_deref(),
            Some("sid=1"),
            "the same-site Lax cookie rode"
        );
    }

    #[test]
    fn should_not_ride_a_lax_cookie_on_a_cross_site_fetch() {
        // The cross-site subresource shape: a cross-site fetch never
        // carries the Lax cookie (the drain is non-top-level).
        let (mock, captured) = NavMock::new_raw(&[(
            "http://api.test/api",
            headered_response("API-OK", &[("Access-Control-Allow-Origin", "*")]),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api').then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        seed_cookie(&mut app, "api.test", "sid=1; SameSite=Lax");
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0),
            "the non-credentialed request rode"
        );
        let requests = recorded(&captured);
        assert_eq!(
            requests[0].1, None,
            "the cross-site Lax cookie stayed off the wire"
        );
    }

    #[test]
    fn should_ride_a_cookie_without_the_attribute_on_a_cross_site_fetch() {
        // The v0 posture pin: enforcement rides the stored attribute — a
        // cookie without `SameSite` rides cross-site (the browser's
        // default-Lax is a recorded refinement, D85). The riding cookie
        // makes the request credentialed, so the explicit origin +
        // permission admit.
        let (mock, captured) = NavMock::new_raw(&[(
            "http://api.test/api",
            headered_response(
                "API-OK",
                &[
                    ("Access-Control-Allow-Origin", "http://nav.test"),
                    ("Access-Control-Allow-Credentials", "true"),
                ],
            ),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api').then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        seed_cookie(&mut app, "api.test", "sess=1");
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        let requests = recorded(&captured);
        assert_eq!(
            requests[0].1.as_deref(),
            Some("sess=1"),
            "the attribute-less cookie rode cross-site"
        );
    }

    #[test]
    fn should_not_ride_a_strict_cookie_on_a_cross_site_link_navigation() {
        // The link-click shape: a cross-site top-level navigation never
        // carries the Strict cookie (the login-cookie protection — the
        // initiator is the current page's host).
        let (mock, captured) = NavMock::new(&[("http://other.test/x", "<b>X</b>")]);
        let mut app = app_navigating(
            "<a href=\"http://other.test/x\">AB</a>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        seed_cookie(&mut app, "other.test", "sid=1; SameSite=Strict");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the link navigation rode");
        assert_eq!(
            requests[0].1, None,
            "the cross-site Strict cookie stayed off the document request"
        );
    }

    #[test]
    fn should_ride_a_lax_cookie_on_a_cross_site_link_navigation() {
        // The Lax defining behavior over the link path: a cross-site
        // top-level GET navigation carries the cookie.
        let (mock, captured) = NavMock::new(&[("http://other.test/x", "<b>X</b>")]);
        let mut app = app_navigating(
            "<a href=\"http://other.test/x\">AB</a>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        seed_cookie(&mut app, "other.test", "sid=1; SameSite=Lax");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        let requests = recorded(&captured);
        assert_eq!(
            requests[0].1.as_deref(),
            Some("sid=1"),
            "the cross-site top-level GET carried the Lax cookie"
        );
    }

    #[test]
    fn should_block_a_lax_cookie_on_a_cross_site_form_post() {
        // The form-submission shape: a cross-site top-level POST does not
        // carry the Lax cookie (the unsafe-method gate).
        let (mut app, captured) = form_app(
            "<body><form action=\"http://other.test/s\" method=\"POST\"><input name=\"q\" value=\"x\">\
             <button>Go</button></form></body>",
            Some("http://form.test/page"),
            &[("http://other.test/s", "X")],
        );
        seed_cookie(&mut app, "other.test", "sid=1; SameSite=Lax");
        app.cursor = Some(PhysicalPosition::new(8.0, 8.0));
        app.apply_click();
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the button click submitted");
        assert_eq!(requests[0].2, "POST");
        assert_eq!(
            requests[0].1, None,
            "the cross-site POST carried no Lax cookie"
        );
    }

    // --- The XHR surface over the same queue (leg 68, D76) -------------------
    //
    // XHR rides the D75 fetch queue as-is: the instance's `send` queues a
    // typed request next to the fetch entries, the tick's drain step
    // bridges it to the same client, and the settle fires the realm-side
    // `onload`/`onerror` handlers over the settled instance — the queue
    // and drain machinery are generic; the realm surface is the new work.

    #[test]
    fn should_drive_a_page_xhr_through_the_tick() {
        // The chain closes end-to-end for XHR: the inline script executes
        // at page load (D73), constructs an instance, opens it, sends —
        // the tick's drain settles it through the navigation surface's
        // client and the `onload` handler fires over the settled state.
        let (mock, captured) = NavMock::new(&[("http://nav.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>var x = new XMLHttpRequest(); \
             x.open('GET', 'http://nav.test/api'); \
             x.onload = function () { \
                 window.__status = x.status; \
                 window.__text = x.responseText; \
                 window.__rs = x.readyState; \
             }; \
             x.send();</script></body>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        assert_eq!(
            realm_flag(&mut app, "__text"),
            rowser_script::ScriptValue::String("API-OK".to_owned())
        );
        assert_eq!(
            realm_flag(&mut app, "__rs"),
            rowser_script::ScriptValue::Number(4.0),
            "the instance reaches DONE at the settle"
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "exactly one request rode the client");
        assert_eq!(requests[0].0, "http://nav.test/api");
        assert_eq!(requests[0].2, "GET");
    }

    #[test]
    fn should_ride_an_xhr_post_with_its_body() {
        // The open method and the send body ride the queued request the
        // same way the fetch init dict shapes its request (D75).
        let (mock, captured) = NavMock::new(&[("http://nav.test/search", "R")]);
        let mut app = app_navigating(
            "<body><script>var x = new XMLHttpRequest(); \
             x.open('POST', 'http://nav.test/search'); \
             x.onload = function () { window.__status = x.status; }; \
             x.send('q=1');</script></body>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].2, "POST", "the method rides");
        assert_eq!(requests[0].3, b"q=1".to_vec(), "the body rides");
    }

    #[test]
    fn should_fire_onerror_when_the_xhr_connector_fails() {
        // The net stack's failure reaches the instance as a network
        // error: DONE with the status at 0 and `onerror` fired — the
        // window survives (the D26 report-and-continue posture).
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = app_navigating(
            "<body><script>var x = new XMLHttpRequest(); \
             x.open('GET', 'http://nav.test/missing'); \
             x.onerror = function () { \
                 window.__rs = x.readyState; \
                 window.__status = x.status; \
             }; \
             x.send();</script></body>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__rs"),
            rowser_script::ScriptValue::Number(4.0)
        );
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(0.0),
            "a network error leaves the status at 0"
        );
        assert!(app.script.is_some(), "the window survived the error");
    }

    #[test]
    fn should_fire_onerror_when_the_page_has_no_client() {
        // The client-less page (the file/default entries — the D68
        // recorded state) settles every queued request as a network
        // error; the XHR instance fires `onerror` and the window survives.
        let mut app = app_over(
            "<body><script>var x = new XMLHttpRequest(); \
             x.open('GET', 'http://nav.test/api'); \
             x.onerror = function () { window.__rs = x.readyState; }; \
             x.send();</script></body>",
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__rs"),
            rowser_script::ScriptValue::Number(4.0)
        );
        assert!(app.script.is_some(), "the window survived the error");
    }

    // --- The cross-origin policy over the same drain (leg 73, D81) ------------
    //
    // The D75/D76 drain gates every queued request through the D81 policy
    // primitives before the wire (the mixed-content block, the
    // non-simple fail-closed) and the CORS response gate after it; the
    // fetch promise and the XHR handlers settle over the same outcomes —
    // the queue and drain machinery stay generic, the policy is the new
    // work.

    #[test]
    fn should_ride_a_same_origin_fetch_ungated() {
        // The page origin and the request origin match: no Origin header,
        // no response gate — the D75 shape rides unchanged (the v0
        // same-origin posture; the Origin header on same-origin requests
        // is a recorded refinement).
        let (mock, captured) = NavMock::new(&[("http://nav.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://nav.test/api').then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/page.html").unwrap()),
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].5, None,
            "a same-origin request carries no Origin header"
        );
    }

    #[test]
    fn should_admit_a_cross_origin_fetch_with_a_matching_allow_origin() {
        // The cross-origin simple GET rides with the Origin header, and
        // the response's Access-Control-Allow-Origin matches the page
        // origin: the promise resolves.
        let (mock, captured) = NavMock::new_raw(&[(
            "http://api.test/api",
            headered_response(
                "API-OK",
                &[("Access-Control-Allow-Origin", "http://nav.test")],
            ),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api').then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].5.as_deref(),
            Some("http://nav.test"),
            "the page origin rides the Origin header"
        );
    }

    #[test]
    fn should_gate_a_cross_origin_fetch_without_allow_origin() {
        // The simple cross-origin GET rides the wire, but the response
        // lacks Access-Control-Allow-Origin: the promise rejects with the
        // rendered gate reason (the D75 network-error shape) and the
        // window survives.
        let (mock, captured) = NavMock::new(&[("http://api.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api').then(function () { \
             window.__resolved = 1; }, function (error) { \
             window.__rejected = error.message; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        let message = match realm_flag(&mut app, "__rejected") {
            rowser_script::ScriptValue::String(message) => message,
            other => panic!("the fetch must reject, got {other:?}"),
        };
        assert!(
            message.contains("Access-Control-Allow-Origin"),
            "the rejection names the missing header: {message}"
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the simple GET rode the wire");
        assert!(app.script.is_some(), "the window survived the gate");
    }

    #[test]
    fn should_admit_a_wildcard_allow_origin_without_credentials() {
        // `*` admits a non-credentialed cross-origin response (the jar
        // carries no cookie for the target host).
        let (mock, _captured) = NavMock::new_raw(&[(
            "http://api.test/api",
            headered_response("API-OK", &[("Access-Control-Allow-Origin", "*")]),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api').then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
    }

    #[test]
    fn should_block_a_wildcard_allow_origin_once_cookies_ride() {
        // The credentialed shape (the v0 drain keys it off the jar — a
        // request the jar would attach cookies to): the first pass's
        // Set-Cookie lands for the target host, and the second pass's
        // `*` response is now blocked (an explicit origin would be
        // required).
        let (mock, captured) = NavMock::new_raw(&[
            (
                "http://api.test/seed",
                headered_response(
                    "SEED",
                    &[
                        ("Access-Control-Allow-Origin", "*"),
                        ("Set-Cookie", "sess=1"),
                    ],
                ),
            ),
            (
                "http://api.test/data",
                headered_response("DATA", &[("Access-Control-Allow-Origin", "*")]),
            ),
        ]);
        let mut app = app_navigating(
            "<body><script> \
             fetch('http://api.test/seed').then(function (r) { window.__seed = r.status; }); \
             fetch('http://api.test/data').then(function () { \
                 window.__data_resolved = 1; }, function (error) { \
                 window.__data_err = error.message; }); \
             </script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__seed"),
            rowser_script::ScriptValue::Number(200.0),
            "the non-credentialed first pass rode"
        );
        let message = match realm_flag(&mut app, "__data_err") {
            rowser_script::ScriptValue::String(message) => message,
            other => panic!("the credentialed second pass must block, got {other:?}"),
        };
        assert!(
            message.contains("credentials"),
            "the rejection names the credential shape: {message}"
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 2, "both passes rode the wire");
    }

    #[test]
    fn should_admit_a_credentialed_cross_origin_fetch_with_permissions() {
        // The credentialed shape with an explicit origin + the
        // Access-Control-Allow-Credentials permission: the response is
        // visible (the seed pass puts the cookie in the jar first).
        let (mock, _captured) = NavMock::new_raw(&[
            (
                "http://api.test/seed",
                headered_response(
                    "SEED",
                    &[
                        ("Access-Control-Allow-Origin", "*"),
                        ("Set-Cookie", "sess=1"),
                    ],
                ),
            ),
            (
                "http://api.test/data",
                headered_response(
                    "DATA",
                    &[
                        ("Access-Control-Allow-Origin", "http://nav.test"),
                        ("Access-Control-Allow-Credentials", "true"),
                    ],
                ),
            ),
        ]);
        let mut app = app_navigating(
            "<body><script> \
             fetch('http://api.test/seed'); \
             fetch('http://api.test/data').then(function (r) { \
                 window.__status = r.status; }); \
             </script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
    }

    #[test]
    fn should_block_mixed_content_before_the_wire() {
        // The N3 shape: an https page loading an http resource is blocked
        // before the wire — the mock records no request (the D26
        // fail-closed posture; the rejection message names the class).
        let (mock, captured) = NavMock::new(&[("http://api.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api').then(function () { \
             window.__resolved = 1; }, function (error) { \
             window.__rejected = error.message; });</script></body>",
            mock,
            Some(Url::parse("https://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        let message = match realm_flag(&mut app, "__rejected") {
            rowser_script::ScriptValue::String(message) => message,
            other => panic!("the mixed-content fetch must reject, got {other:?}"),
        };
        assert!(
            message.contains("mixed content"),
            "the rejection names the mixed-content class: {message}"
        );
        let requests = recorded(&captured);
        assert!(requests.is_empty(), "the mixed-content request never rode");
        assert!(app.script.is_some(), "the window survived the block");
    }

    #[test]
    fn should_fail_closed_on_a_non_simple_cross_origin_request() {
        // The preflight class: a cross-origin PUT is non-simple — v0 has
        // no preflight, so the request fail-closes before the wire (the
        // recorded refinement; sending it without the preflight would be
        // the side-effect shape the preflight exists to gate).
        let (mock, captured) = NavMock::new(&[("http://api.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api', { method: 'PUT' \
             }).then(function () { \
                 window.__resolved = 1; }, function (error) { \
                 window.__rejected = error.message; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        let message = match realm_flag(&mut app, "__rejected") {
            rowser_script::ScriptValue::String(message) => message,
            other => panic!("the non-simple fetch must reject, got {other:?}"),
        };
        assert!(
            message.contains("preflight"),
            "the rejection names the preflight class: {message}"
        );
        let requests = recorded(&captured);
        assert!(requests.is_empty(), "the non-simple request never rode");
    }

    #[test]
    fn should_ride_a_cross_origin_post_as_a_simple_request() {
        // POST is in the simple set: the cross-origin POST rides with the
        // Origin header and the matching ACAO admits the response.
        let (mock, captured) = NavMock::new_raw(&[(
            "http://api.test/search",
            headered_response("R", &[("Access-Control-Allow-Origin", "http://nav.test")]),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/search', { method: 'POST', \
             body: 'q=1' }).then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].2, "POST", "the method rides");
        assert_eq!(requests[0].3, b"q=1".to_vec(), "the body rides");
        assert_eq!(requests[0].5.as_deref(), Some("http://nav.test"));
    }

    #[test]
    fn should_ride_page_headers_on_a_same_origin_fetch() {
        // The D89 shape: the init's headers ride the wire request in
        // registration order (same origin — no Origin header, no
        // simplicity gate).
        let (mock, captured) = NavMock::new(&[("http://nav.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://nav.test/api', { headers: { \
             'X-Token': 'abc', 'Accept': 'application/json' \
             } }).then(function (r) { window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].6,
            vec![
                ("X-Token".to_owned(), "abc".to_owned()),
                ("Accept".to_owned(), "application/json".to_owned()),
            ],
            "the page's headers ride in registration order"
        );
    }

    #[test]
    fn should_ride_xhr_headers_through_the_drain() {
        // The D89 XHR shape: setRequestHeader accumulates between open
        // and send; the pairs ride the queued request in call order.
        let (mock, captured) = NavMock::new(&[("http://nav.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>var x = new XMLHttpRequest(); \
             x.open('GET', 'http://nav.test/api'); \
             x.setRequestHeader('X-Token', 'abc'); \
             x.setRequestHeader('Accept', 'text/plain'); \
             x.onload = function () { window.__status = x.status; }; \
             x.send();</script></body>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].6,
            vec![
                ("X-Token".to_owned(), "abc".to_owned()),
                ("Accept".to_owned(), "text/plain".to_owned()),
            ],
            "the accumulated pairs ride in call order"
        );
    }

    #[test]
    fn should_ride_response_headers_through_the_drain() {
        // The D90 ride upgraded at D91: the wire response's headers ride
        // the settle — the fetch response's `headers` Headers surface
        // and the XHR's getResponseHeader both see them (same origin —
        // no CORS gate).
        let (mock, _captured) = NavMock::new_raw(&[(
            "http://nav.test/api",
            headered_response(
                "API-OK",
                &[("Content-Type", "text/plain"), ("X-Server", "nav")],
            ),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://nav.test/api').then(function (r) { \
             window.__fetch_header = r.headers.get('x-server'); }); \
             var x = new XMLHttpRequest(); \
             x.open('GET', 'http://nav.test/api'); \
             x.onload = function () { \
                 window.__xhr_header = x.getResponseHeader('x-server'); }; \
             x.send();</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__fetch_header"),
            rowser_script::ScriptValue::String("nav".to_owned()),
            "the response's headers ride the fetch response object's Headers surface"
        );
        assert_eq!(
            realm_flag(&mut app, "__xhr_header"),
            rowser_script::ScriptValue::String("nav".to_owned()),
            "the response's headers ride the XHR instance"
        );
    }

    #[test]
    fn should_fail_closed_on_a_cross_origin_fetch_with_a_custom_header() {
        // The D81 gate extends to the D89 headers: a non-safelisted header
        // makes the cross-origin request non-simple — v0 has no preflight,
        // so it fail-closes before the wire (the recorded refinement).
        let (mock, captured) = NavMock::new(&[("http://api.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api', { headers: { \
             'X-Custom': '1' } }).then(function () { \
                 window.__resolved = 1; }, function (error) { \
                 window.__rejected = error.message; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        let message = match realm_flag(&mut app, "__rejected") {
            rowser_script::ScriptValue::String(message) => message,
            other => panic!("the non-simple fetch must reject, got {other:?}"),
        };
        assert!(
            message.contains("preflight"),
            "the rejection names the preflight class: {message}"
        );
        let requests = recorded(&captured);
        assert!(requests.is_empty(), "the non-simple request never rode");
    }

    #[test]
    fn should_ride_a_cross_origin_post_with_a_safelisted_content_type() {
        // The simple-request interaction: a safelisted Content-Type keeps
        // the cross-origin POST simple — it rides with the Origin header
        // (after the page's headers) and the matching ACAO admits it.
        let (mock, captured) = NavMock::new_raw(&[(
            "http://api.test/search",
            headered_response("R", &[("Access-Control-Allow-Origin", "http://nav.test")]),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/search', { method: 'POST', \
             body: 'q=1', headers: { 'Content-Type': 'text/plain' \
             } }).then(function (r) { window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].6,
            vec![
                ("Content-Type".to_owned(), "text/plain".to_owned()),
                ("Origin".to_owned(), "http://nav.test".to_owned()),
            ],
            "the page's header rides first; the drain's Origin joins after"
        );
    }

    #[test]
    fn should_fire_onerror_for_a_gated_cross_origin_xhr() {
        // The XHR shape of the same gate: the blocked response settles as
        // a network error — DONE with the status at 0 and `onerror` fired
        // (the D76 settle shape; the window survives).
        let (mock, _captured) = NavMock::new(&[("http://api.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>var x = new XMLHttpRequest(); \
             x.open('GET', 'http://api.test/api'); \
             x.onerror = function () { \
                 window.__rs = x.readyState; \
                 window.__status = x.status; \
             }; \
             x.send();</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__rs"),
            rowser_script::ScriptValue::Number(4.0)
        );
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(0.0),
            "the gated response leaves the status at 0"
        );
        assert!(app.script.is_some(), "the window survived the gate");
    }

    // --- The CSP machinery over the drain (leg 74, D82) -----------------------
    //
    // The document's response headers deliver the policy (enforce +
    // report-only) to the windowed state — per document, reset on every
    // navigation — and the drain's connect class rides the D82 check:
    // an enforced violation fails closed before the wire (the D81
    // settle shape — the fetch promise rejects with the rendered
    // violation), a report-only violation reports and rides. The queue
    // and drain machinery stay generic; the policy is the new work.

    /// Builds a `NavigationResult` over `headers` (the delivery tests'
    /// fixture — the D81 `headered_response` sibling at the result level).
    fn navigation_result_with_headers(headers: &[(&str, &str)]) -> NavigationResult {
        NavigationResult {
            final_url: Url::parse("http://nav.test/").unwrap(),
            status: 200,
            headers: headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            html: "<b>AB</b>".to_owned(),
        }
    }

    #[test]
    fn should_deliver_the_csp_headers_and_reset_them_per_document() {
        let mut app = app_over_with("<b>AB</b>", None, Some(memory_store()), BTreeMap::new());
        app.apply_navigated_result(navigation_result_with_headers(&[
            ("Content-Security-Policy", "default-src 'self'"),
            ("Content-Security-Policy-Report-Only", "connect-src 'none'"),
        ]));
        assert!(app.csp.is_some(), "the enforce policy rides");
        assert!(
            app.csp_report_only.is_some(),
            "the report-only policy rides"
        );
        // A document without the headers resets both — a policy never
        // outlives the document that delivered it.
        app.apply_navigated_result(navigation_result_with_headers(&[]));
        assert!(app.csp.is_none());
        assert!(app.csp_report_only.is_none());
    }

    #[test]
    fn should_fail_closed_to_no_policy_on_a_malformed_header() {
        // The D82 delivery posture: a malformed policy header fails
        // closed to no policy (reported on stderr — the D26 posture: the
        // document rides without the policy, the window survives).
        let mut app = app_over_with("<b>AB</b>", None, Some(memory_store()), BTreeMap::new());
        app.apply_navigated_result(navigation_result_with_headers(&[(
            "Content-Security-Policy",
            "default-src",
        )]));
        assert!(
            app.csp.is_none(),
            "a malformed policy fails closed to no policy"
        );
    }

    #[test]
    fn should_deliver_only_the_first_csp_header() {
        // The v0 posture: the first header of the name rides (the D81
        // `Response::header` posture); the repeat is a recorded refinement.
        let mut app = app_over_with("<b>AB</b>", None, Some(memory_store()), BTreeMap::new());
        app.apply_navigated_result(navigation_result_with_headers(&[
            ("Content-Security-Policy", "connect-src 'none'"),
            ("Content-Security-Policy", "connect-src *"),
        ]));
        let policy = app.csp.expect("the first header must ride");
        // The first header's 'none' blocks everything; the repeat would
        // admit everything — the delivered policy must be the first.
        let violation = rowser_net::csp_connect_check(
            &policy,
            &Url::parse("http://nav.test/").unwrap(),
            &Url::parse("http://nav.test/api").unwrap(),
        );
        assert!(violation.is_some(), "the first header's 'none' must govern");
    }

    #[test]
    fn should_block_a_cross_origin_fetch_under_default_src_self() {
        // The enforced violation fails closed before the wire: no request
        // is recorded, the fetch promise rejects with the rendered
        // violation, and the window survives (the D81 settle shape).
        let (mock, captured) = NavMock::new(&[("http://api.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api').then(function () { \
             window.__resolved = 1; }, function (error) { \
             window.__rejected = error.message; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.csp = CspPolicy::parse("default-src 'self'").ok();
        app.tick_scripts_at(0);
        let message = match realm_flag(&mut app, "__rejected") {
            rowser_script::ScriptValue::String(message) => message,
            other => panic!("the fetch must reject, got {other:?}"),
        };
        assert!(
            message.contains("default-src"),
            "the rejection names the directive: {message}"
        );
        assert!(
            recorded(&captured).is_empty(),
            "the blocked request never reached the wire"
        );
        assert!(app.script.is_some(), "the window survived the gate");
    }

    #[test]
    fn should_admit_a_fetch_the_connect_src_allows() {
        // connect-src present: default-src does not gate the connect
        // class — the admitted host rides (the D75 shape unchanged; the
        // response carries the D81 ACAO the cross-origin gate requires).
        let (mock, captured) = NavMock::new_raw(&[(
            "http://api.test/api",
            headered_response(
                "API-OK",
                &[("Access-Control-Allow-Origin", "http://nav.test")],
            ),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api').then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.csp = CspPolicy::parse("default-src 'none'; connect-src api.test").ok();
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        assert_eq!(recorded(&captured).len(), 1, "the admitted request rode");
    }

    #[test]
    fn should_ride_a_same_origin_fetch_under_default_src_self() {
        // 'self' admits the page's own origin — the same-origin fetch
        // rides (the D75 shape unchanged under the policy).
        let (mock, captured) = NavMock::new(&[("http://nav.test/api", "API-OK")]);
        let mut app = app_navigating(
            "<body><script>fetch('http://nav.test/api').then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.csp = CspPolicy::parse("default-src 'self'").ok();
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0)
        );
        assert_eq!(recorded(&captured).len(), 1);
    }

    #[test]
    fn should_report_a_report_only_violation_and_ride() {
        // The report-only policy flags the violation (the report rides
        // the app's stderr) but the request rides — the D82 shape (the
        // response carries the D81 ACAO the cross-origin gate requires).
        let (mock, captured) = NavMock::new_raw(&[(
            "http://api.test/api",
            headered_response(
                "API-OK",
                &[("Access-Control-Allow-Origin", "http://nav.test")],
            ),
        )]);
        let mut app = app_navigating(
            "<body><script>fetch('http://api.test/api').then(function (r) { \
             window.__status = r.status; });</script></body>",
            mock,
            Some(Url::parse("http://nav.test/").unwrap()),
        );
        app.csp_report_only = CspPolicy::parse("connect-src 'none'").ok();
        app.tick_scripts_at(0);
        assert_eq!(
            realm_flag(&mut app, "__status"),
            rowser_script::ScriptValue::Number(200.0),
            "the report-only violation does not block"
        );
        assert_eq!(recorded(&captured).len(), 1, "the flagged request rode");
    }

    // --- Keyboard button activation (leg 56, D64) -----------------------------
    //
    // Enter/Space on a focused `<button>` dispatch its `click` through the
    // D60 identity path — the keyboard shape of the windowed click
    // dispatch (the D60-recorded "mouse-only activation" refinement).

    /// Registers a click listener on the element with `id` that counts
    /// dispatches into `window.__hits`.
    fn register_click_counter(app: &mut WindowApp, id: &str) {
        app.script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate(&format!(
                "document.getElementById('{id}').addEventListener('click', function () {{ \
                 window.__hits = (window.__hits || 0) + 1; }});"
            ))
            .expect("the registration evaluates");
    }

    /// Reads the windowed app's script-surface `window.__hits` counter.
    fn script_hits(app: &mut WindowApp) -> rowser_script::ScriptValue {
        app.script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate("window.__hits")
            .expect("valid source")
    }

    #[test]
    fn should_dispatch_a_button_click_when_enter_is_pressed_while_the_button_is_focused() {
        // The button's value run ("AB" at the body's pen — the D60 test's
        // geometry) focuses on a click, which also dispatches its click
        // (hits 1); Enter on the focused button dispatches a second click.
        let mut app = app_over("<body><button id=\"b\">AB</button></body>");
        register_click_counter(&mut app, "b");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "the focusing click dispatched"
        );
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(2.0),
            "Enter activated the focused button"
        );
    }

    #[test]
    fn should_dispatch_a_button_click_when_space_is_pressed_while_the_button_is_focused() {
        // Space is the button's other activation key (the same character
        // form the checkbox toggle reads — D25).
        let mut app = app_over("<body><button id=\"b\">AB</button></body>");
        register_click_counter(&mut app, "b");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Character(" ".into()));
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(2.0),
            "Space activated the focused button"
        );
    }

    #[test]
    fn should_not_dispatch_other_keys_while_a_button_is_focused() {
        // Only the activation keys dispatch: a character, Backspace, and
        // the scroll keys leave the focused button's counter alone (the
        // scroll keys move the page — D37 — and focus survives scrolling).
        let mut app = app_over("<body><button id=\"b\">AB</button></body>");
        register_click_counter(&mut app, "b");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Character("C".into()));
        app.apply_key(&Key::Named(NamedKey::Backspace));
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        app.apply_key(&Key::Named(NamedKey::Home));
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "non-activation keys dispatch nothing"
        );
    }

    #[test]
    fn should_not_dispatch_a_button_click_when_the_focused_control_is_not_a_button() {
        // The activation branch is button-only: a focused checkbox toggles
        // on Space without dispatching (the D25/D43 toggle semantics stay —
        // the browser's checkbox click-on-Space is a default-action slice),
        // and Enter dispatches nothing.
        let mut app = app_over("<body><input type=\"checkbox\" id=\"c\"></body>");
        register_click_counter(&mut app, "c");
        // Click focuses the checkbox, toggles it, and dispatches its click
        // (hits 1 — the focusing click); Space toggles again without
        // dispatching, and Enter dispatches nothing.
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "the focusing click dispatched"
        );
        app.apply_key(&Key::Character(" ".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "checkbox Space/Enter toggle or fall through — they never dispatch"
        );
    }

    #[test]
    fn should_dispatch_a_link_click_when_enter_is_pressed_while_the_link_is_focused() {
        // The keyboard shape of the D68 windowed link navigation (leg 62,
        // D70): Enter on a focused link dispatches its `click` through the
        // D60 identity path — the same ordering the mouse click rides (a
        // page script sees the click first) — then attempts the navigation.
        // Without a navigation surface the attempt is focus-only (the D68
        // recorded v0 state — the file/default entries carry no URL), and
        // the surviving script surface keeps the counter readable.
        let mut app = app_over("<body><a id=\"l\" href=\"basic.html\">AB</a></body>");
        register_click_counter(&mut app, "l");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "the focusing click dispatched"
        );
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(2.0),
            "Enter dispatched the focused link's click"
        );
        assert_eq!(
            app.base_url, None,
            "focus-only without a navigation surface"
        );
    }

    #[test]
    fn should_navigate_when_enter_is_pressed_while_a_link_is_focused() {
        // The keyboard shape rides the D68 navigation surface end-to-end
        // (leg 62, D70): the focused state rides the D68 fail-closed path
        // (a relative href with no base — the click focuses, the
        // resolution fail-closes without fetching, the focus survives),
        // then the document's base URL appears and Enter resolves the
        // href against it and navigates. The Enter dispatch itself is
        // pinned by the no-surface test above — a successful navigation
        // rebuilds the script surface, so the assertions here ride the
        // fetch record, the presented document, and the base URL.
        let (mock, captured) = NavMock::new(&[("http://nav.test/dir/b.html", "<b>BC</b>")]);
        let mut app = app_navigating("<a id=\"l\" href=\"b.html\">AB</a>", mock, None);
        register_click_counter(&mut app, "l");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "the focusing click dispatched"
        );
        let requests = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone();
        assert!(
            requests.is_empty(),
            "the relative href fail-closed without fetching (no base)"
        );
        // The base URL appears (the entry posture); Enter now resolves.
        app.base_url = Some(Url::parse("http://nav.test/dir/a.html").unwrap());
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string).as_deref(),
            Some("http://nav.test/dir/b.html"),
            "Enter navigated and the base URL tracks the page"
        );
        let page = app.page.expect("the presented page must exist");
        assert_eq!(document_text(page.document()), "BC", "page B is presented");
        let requests = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].0, "http://nav.test/dir/b.html",
            "the relative href resolved against the base"
        );
    }

    #[test]
    fn should_not_activate_a_link_when_space_is_pressed_while_the_link_is_focused() {
        // Parity posture (leg 62, D70): links activate on Enter. Space on
        // a focused link scrolls the page in Firefox/Chrome — v0's scroll
        // keys do not include Space yet (a recorded refinement) — so
        // Space leaves the focused link alone: no dispatch, no navigation.
        let mut app = app_over("<body><a id=\"l\" href=\"basic.html\">AB</a></body>");
        register_click_counter(&mut app, "l");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Character(" ".into()));
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "Space on a focused link dispatches nothing"
        );
        assert_eq!(
            app.base_url, None,
            "Space on a focused link never navigates"
        );
    }

    #[test]
    fn should_not_activate_a_link_when_other_keys_are_pressed_while_the_link_is_focused() {
        // Only Enter activates the focused link: a character, Backspace,
        // and the scroll keys leave it alone (the scroll keys move the
        // page — D37 — and focus survives scrolling, the D64 precedent).
        let mut app = app_over("<body><a id=\"l\" href=\"basic.html\">AB</a></body>");
        register_click_counter(&mut app, "l");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Character("C".into()));
        app.apply_key(&Key::Named(NamedKey::Backspace));
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        app.apply_key(&Key::Named(NamedKey::Home));
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "non-activation keys leave the focused link alone"
        );
    }

    // --- Form editing (leg 24) ------------------------------------------------
    //
    // The 64 px em fixture makes the edited value's ink observable at the
    // D30-pinned blit positions: A at (3, 6), B at (35, 6), C at (73, 6),
    // full ink at blit + (1, 1). The surface maps 1:1 at scroll 0, so
    // window px are document px.

    /// The typing fixture: a text input showing "AB" at 64 px em.
    const TYPING_HTML: &str = "<style>body { font-size: 64px }</style>\
                              <body><input type=\"text\" value=\"AB\"></body>";
    /// The C glyph's full-coverage ink pixel at 64 px (blit (73, 6) + 1,1).
    const C_INK: (i32, i32) = (74, 7);

    #[test]
    fn should_type_into_a_focused_text_input() {
        let mut app = app_over(TYPING_HTML);
        // Click inside the input's value run: it focuses (D41) and the
        // ring paints; the C ink is absent before the edit.
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the input focuses");
        assert_eq!(app.framebuffer.pixel(C_INK.0, C_INK.1), Some(Color::WHITE));
        // Type "C": the edit re-layouts with the new value and re-presents.
        app.apply_key(&Key::Character("C".into()));
        assert_eq!(
            app.framebuffer.pixel(C_INK.0, C_INK.1),
            Some(Color::BLACK),
            "the edited value's ink appears"
        );
        // The focus survives the edit (same run path, fresh geometry).
        assert!(app.focus.focused().is_some());
        // Backspace removes it again.
        app.apply_key(&Key::Named(NamedKey::Backspace));
        assert_eq!(app.framebuffer.pixel(C_INK.0, C_INK.1), Some(Color::WHITE));
    }

    #[test]
    fn should_inject_input_when_the_control_seams_press() {
        // The control plane's injection seams (leg 171 — D179) ride the
        // winit handler's pressed path exactly: the click sets the
        // cursor + rides the button's apply arm; the text seam rides one
        // character-event per character; the key seam rides
        // `apply_key` verbatim.
        let mut app = app_over(TYPING_HTML);
        app.inject_click(5, 8, MouseButton::Left);
        assert!(app.focus.focused().is_some(), "the injected click focuses");
        app.inject_text("C");
        assert_eq!(
            app.framebuffer.pixel(C_INK.0, C_INK.1),
            Some(Color::BLACK),
            "the injected text's ink appears"
        );
        app.inject_key(&Key::Named(NamedKey::Backspace));
        assert_eq!(
            app.framebuffer.pixel(C_INK.0, C_INK.1),
            Some(Color::WHITE),
            "the injected named key removes it"
        );
    }

    #[test]
    fn should_inject_a_right_click_when_the_menu_button_seam_rides() {
        // The right button's injection rides `apply_right_click` (the
        // D164 menu seam) — the button mapping is the winit handler's.
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            NavMock::new(&[]).0,
            None,
        );
        app.inject_click(2, 8, MouseButton::Right);
        assert!(
            app.context_menu.is_some(),
            "the injected right button opens the menu"
        );
    }

    #[test]
    fn should_capture_navigation_keys_when_a_text_control_is_focused() {
        // A tall page (five 100 px bands below a 16 px input line) with a
        // text input at the top: the focused editable control captures the
        // navigation keys — they move the caret, not the viewport (leg 24).
        let html = "<style>body { margin: 0 } div { width: 640px; height: 100px }</style>\
                    <input type=\"text\" value=\"AB\">\
                    <div></div><div></div><div></div><div></div><div></div>";
        let mut app = app_over(html);
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the input focuses");
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        app.apply_key(&Key::Named(NamedKey::PageDown));
        app.apply_key(&Key::Named(NamedKey::End));
        assert_eq!(
            app.scroll.offset(),
            0.0,
            "the focused control captures the navigation keys"
        );
    }

    #[test]
    fn should_scroll_when_a_non_editable_control_is_focused() {
        // The same page with a <button> instead of the input: a focused
        // non-editable control does not capture — the navigation keys
        // scroll the page (D37).
        let html = "<style>body { margin: 0 } div { width: 640px; height: 100px }</style>\
                    <button>AB</button>\
                    <div></div><div></div><div></div><div></div><div></div>";
        let mut app = app_over(html);
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the button focuses");
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(app.scroll.offset(), 40.0, "the page scrolls (one step)");
    }

    #[test]
    fn should_ignore_editing_keys_without_a_focused_editable_control() {
        // No focus: characters and editing keys are not captured (the
        // placeholder's zero-range scroll keeps them harmless).
        let mut app = app_over(TYPING_HTML);
        app.apply_key(&Key::Character("C".into()));
        app.apply_key(&Key::Named(NamedKey::Backspace));
        assert_eq!(app.framebuffer.pixel(C_INK.0, C_INK.1), Some(Color::WHITE));
        // A focused non-editable run (a link) also does not capture.
        let mut app = app_over("<body><a href=\"x\">AB</a></body>");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the link focuses");
        app.apply_key(&Key::Character("C".into()));
        assert_eq!(app.framebuffer.pixel(C_INK.0, C_INK.1), Some(Color::WHITE));
    }

    // --- Select option navigation (leg 34) ------------------------------------

    /// The laid-out text of the run at `path` (the state-level
    /// observation the select-navigation tests use — the D37/D40/D42
    /// precedent: the state machine is unit-tested end-to-end).
    fn run_text(app: &WindowApp, path: &[usize]) -> Option<String> {
        hit::run_at(app.page.as_ref()?.result(), path).map(|run| run.text.clone())
    }

    #[test]
    fn should_navigate_a_focused_select_with_the_arrow_keys() {
        // A tall page (five 100 px bands below a select line) with a
        // three-option select at the top: the focused select captures
        // the arrows — they step the selection, not the viewport (leg
        // 34). No option carries `selected`, so the first option ("A")
        // seeds the selection.
        let html = "<style>body { margin: 0 } div { width: 640px; height: 100px }</style>\
                    <select><option>A</option><option>B</option><option>C</option></select>\
                    <div></div><div></div><div></div><div></div><div></div>";
        let mut app = app_over(html);
        app.cursor = Some(PhysicalPosition::new(4.0, 8.0));
        app.apply_click();
        let path = app.focus.focused().cloned().expect("the select focuses");
        assert_eq!(
            run_text(&app, &path).as_deref(),
            Some("A"),
            "the seed option shows"
        );
        // Down steps to the next option; the arrows are captured, so
        // the page does not scroll (the D37 scroll stays at 0).
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(
            run_text(&app, &path).as_deref(),
            Some("B"),
            "Down steps down"
        );
        assert_eq!(app.scroll.offset(), 0.0, "the focused select captures");
        // Up steps back.
        app.apply_key(&Key::Named(NamedKey::ArrowUp));
        assert_eq!(run_text(&app, &path).as_deref(), Some("A"), "Up steps up");
        // Clamped at the ends: no wrap, no change (the D42 contract:
        // a no-op re-presents nothing and scrolls nothing).
        app.apply_key(&Key::Named(NamedKey::ArrowUp));
        assert_eq!(
            run_text(&app, &path).as_deref(),
            Some("A"),
            "clamped at the first"
        );
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(
            run_text(&app, &path).as_deref(),
            Some("C"),
            "clamped at the last"
        );
        assert_eq!(app.scroll.offset(), 0.0, "still captured");
    }

    #[test]
    fn should_scroll_when_a_focused_select_has_no_options() {
        // Fail closed: an option-less select has nothing to navigate —
        // the arrows fall through to the scroll (D37). The select's
        // empty value keeps its D45 intrinsic box, so it still clicks
        // and focuses.
        let html = "<style>body { margin: 0 } div { width: 640px; height: 100px }</style>\
                    <select></select>\
                    <div></div><div></div><div></div><div></div><div></div>";
        let mut app = app_over(html);
        app.cursor = Some(PhysicalPosition::new(4.0, 8.0));
        app.apply_click();
        assert!(
            app.focus.focused().is_some(),
            "the option-less select focuses"
        );
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(app.scroll.offset(), 40.0, "the page scrolls (one step)");
    }

    #[test]
    fn should_keep_a_navigated_select_across_an_edit_relayout() {
        // A select beside a block-level text input: navigate the select,
        // then type into the input — the re-layout carries both override
        // maps ([`crate::form::FormState::values`]), so the select keeps
        // its navigated option (the D43 toggles-survive-edits precedent).
        let html = "<body><select><option>A</option><option>B</option></select>\
                    <div><input type=\"text\" value=\"AB\"></div></body>";
        let mut app = app_over(html);
        // The select's "A" shapes at (0, 0, 8, 16): click inside it.
        app.cursor = Some(PhysicalPosition::new(4.0, 8.0));
        app.apply_click();
        let select_path = app.focus.focused().cloned().expect("the select focuses");
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(
            run_text(&app, &select_path).as_deref(),
            Some("B"),
            "navigated"
        );
        // The input's line sits below the select line: its "A" shapes at
        // (0, 16, 8, 32) — click inside it and type.
        app.cursor = Some(PhysicalPosition::new(4.0, 24.0));
        app.apply_click();
        let input_path = app.focus.focused().cloned().expect("the input focuses");
        app.apply_key(&Key::Character("C".into()));
        assert_eq!(
            run_text(&app, &input_path).as_deref(),
            Some("ABC"),
            "the edit landed"
        );
        assert_eq!(
            run_text(&app, &select_path).as_deref(),
            Some("B"),
            "the selection survived the re-layout"
        );
    }

    // --- Checkbox/radio toggling (leg 25) --------------------------------------
    //
    // The toggle fixture's geometry: a default checkbox's value "on"
    // shapes to two unmapped glyphs (.notdef advance 300 units each:
    // 4.8 px at 16 px em) — the fragment is (0, 0, 9.6, 16.0); the
    // control box is the 16 px square at the origin; the checked mark
    // (a checkbox check-block) covers (4, 4, 8, 8). The surface maps
    // 1:1 at scroll 0, so window px are document px.

    /// The toggle fixture: a default (unchecked) checkbox at the origin.
    const CHECKBOX_HTML: &str = "<body><input type=\"checkbox\"></body>";
    /// A pixel inside the checked mark (4..12 x 4..12).
    const MARK_INK: (i32, i32) = (8, 8);

    #[test]
    fn should_toggle_a_clicked_checkbox() {
        let mut app = app_over(CHECKBOX_HTML);
        assert_eq!(
            app.framebuffer.pixel(MARK_INK.0, MARK_INK.1),
            Some(Color::WHITE),
            "unchecked: no mark"
        );
        // Click inside the checkbox's fragment: it focuses and toggles —
        // the checked mark paints into the re-presented framebuffer.
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the checkbox focuses");
        assert_eq!(
            app.framebuffer.pixel(MARK_INK.0, MARK_INK.1),
            Some(Color::BLACK),
            "the checked mark appears"
        );
        // Re-clicking the same checkbox toggles it back (focus unchanged).
        app.apply_click();
        assert_eq!(
            app.framebuffer.pixel(MARK_INK.0, MARK_INK.1),
            Some(Color::WHITE),
            "toggled back off"
        );
    }

    #[test]
    fn should_toggle_a_focused_checkbox_with_space() {
        let mut app = app_over(CHECKBOX_HTML);
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            app.framebuffer.pixel(MARK_INK.0, MARK_INK.1),
            Some(Color::BLACK),
            "clicked: checked"
        );
        // Space toggles the focused checkbox (the browser key for it).
        app.apply_key(&Key::Character(" ".into()));
        assert_eq!(
            app.framebuffer.pixel(MARK_INK.0, MARK_INK.1),
            Some(Color::WHITE),
            "space toggled it off"
        );
        app.apply_key(&Key::Character(" ".into()));
        assert_eq!(
            app.framebuffer.pixel(MARK_INK.0, MARK_INK.1),
            Some(Color::BLACK),
            "space toggled it on"
        );
        // A non-space key does not toggle (the focused control is not
        // text-editable, so the key falls through to the scroll path —
        // which Space and "C" are not).
        app.apply_key(&Key::Character("C".into()));
        assert_eq!(
            app.framebuffer.pixel(MARK_INK.0, MARK_INK.1),
            Some(Color::BLACK),
            "no toggle without space"
        );
    }

    #[test]
    fn should_check_a_clicked_radio_and_uncheck_its_group_sibling() {
        // Two same-name radios: the second starts checked (its dot
        // paints); clicking the first checks it and unchecks the sibling.
        // Geometry (measured, D39 precedent): "free " (4 unmapped glyphs
        // + the gap space's advance) and "pro" are adjacent runs — the
        // second radio's fragment starts at x 24.0 (19.2 ink + 4.8 gap
        // space); its box snaps to (24, 0, 16, 16) and its checked dot
        // (3*side/8 inset) to (30, 6, 4, 4).
        let html = "<body><input type=\"radio\" name=\"plan\" value=\"free\">\n\
                    <input type=\"radio\" name=\"plan\" value=\"pro\" checked></body>";
        let mut app = app_over(html);
        assert_eq!(
            app.framebuffer.pixel(31, 8),
            Some(Color::BLACK),
            "the checked radio's dot paints"
        );
        assert_eq!(
            app.framebuffer.pixel(8, 8),
            Some(Color::WHITE),
            "the unchecked radio has no mark"
        );
        // Click the first radio (inside its fragment): it checks and
        // unchecks the sibling — both marks move.
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            app.framebuffer.pixel(8, 8),
            Some(Color::BLACK),
            "the clicked radio checks"
        );
        assert_eq!(
            app.framebuffer.pixel(31, 8),
            Some(Color::WHITE),
            "its sibling unchecks"
        );
        // Clicking the checked radio moves the check back (the group
        // keeps exactly one member checked).
        app.cursor = Some(PhysicalPosition::new(27.0, 8.0));
        app.apply_click();
        assert_eq!(
            app.framebuffer.pixel(8, 8),
            Some(Color::WHITE),
            "the old radio unchecks"
        );
        assert_eq!(
            app.framebuffer.pixel(31, 8),
            Some(Color::BLACK),
            "the clicked radio checks"
        );
    }

    #[test]
    fn should_not_toggle_a_checkbox_clicked_outside_its_fragment() {
        // A miss blurs and toggles nothing.
        let mut app = app_over(CHECKBOX_HTML);
        app.cursor = Some(PhysicalPosition::new(300.0, 8.0));
        app.apply_click();
        assert_eq!(app.focus.focused(), None, "a miss blurs");
        assert_eq!(
            app.framebuffer.pixel(MARK_INK.0, MARK_INK.1),
            Some(Color::WHITE),
            "no toggle on a miss"
        );
        // Without focus, Space is not captured either.
        let mut app = app_over(CHECKBOX_HTML);
        app.apply_key(&Key::Character(" ".into()));
        assert_eq!(
            app.framebuffer.pixel(MARK_INK.0, MARK_INK.1),
            Some(Color::WHITE),
            "no toggle without focus"
        );
    }

    // --- Caret glyph (leg 33) ---------------------------------------------------
    //
    // The typing fixture at 64 px em: A advances 32.0, B 38.4, C 44.8 —
    // the B pen sits at x 32, the value's start at x 0. The surface maps
    // 1:1 at scroll 0, so window px are document px. Row 30 clears the
    // glyph ink at every caret position used here (blits sit at x 3/35/
    // 47 — the bars at x 0/32/44 stay ink-free).

    /// The v0 caret color (leg 33): the focus-ring chrome color.
    const CARET_COLOR: Color = Color::new(0, 95, 204, 255);

    #[test]
    fn should_paint_the_caret_and_move_it_with_the_caret_keys() {
        let mut app = app_over(TYPING_HTML);
        // Click inside the input's value run: it focuses — but a focused
        // control without an edit carries no caret (the edit state is the
        // caret's source).
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the input focuses");
        assert_eq!(
            app.framebuffer.pixel(32, 30),
            Some(Color::WHITE),
            "no caret before the first key"
        );
        // The first caret key seeds the edit (caret at the end) and moves
        // it left: the caret-only move re-presents and the caret paints
        // at the B pen (x 32).
        app.apply_key(&Key::Named(NamedKey::ArrowLeft));
        assert_eq!(
            app.framebuffer.pixel(32, 30),
            Some(CARET_COLOR),
            "the caret at the B pen"
        );
        // One step further left: the caret sits at the value's start.
        app.apply_key(&Key::Named(NamedKey::ArrowLeft));
        assert_eq!(
            app.framebuffer.pixel(0, 30),
            Some(CARET_COLOR),
            "the caret at the value's start"
        );
        assert_eq!(
            app.framebuffer.pixel(32, 30),
            Some(Color::WHITE),
            "the caret moved away from the B pen"
        );
    }

    #[test]
    fn should_keep_the_caret_painting_through_an_edit() {
        let mut app = app_over(TYPING_HTML);
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        // Home: the edit seeds (caret at the end) and jumps to the start
        // — the caret paints at x 0.
        app.apply_key(&Key::Named(NamedKey::Home));
        assert_eq!(
            app.framebuffer.pixel(0, 30),
            Some(CARET_COLOR),
            "the caret at the value's start"
        );
        // Typing "C" inserts at the caret: value "CAB", caret after C —
        // the caret paints at the A pen (C advances 44.8 px at 64 px em).
        app.apply_key(&Key::Character("C".into()));
        assert_eq!(
            app.framebuffer.pixel(44, 30),
            Some(CARET_COLOR),
            "the caret after the typed character"
        );
        assert_eq!(
            app.framebuffer.pixel(0, 30),
            Some(Color::WHITE),
            "the caret moved with the edit"
        );
        // Backspace removes C: value "AB", caret back at the start.
        app.apply_key(&Key::Named(NamedKey::Backspace));
        assert_eq!(
            app.framebuffer.pixel(0, 30),
            Some(CARET_COLOR),
            "the caret back at the start"
        );
        // ArrowRight steps it to the B pen (32.0 px).
        app.apply_key(&Key::Named(NamedKey::ArrowRight));
        assert_eq!(
            app.framebuffer.pixel(32, 30),
            Some(CARET_COLOR),
            "the caret at the B pen"
        );
    }

    // --- Resize relayout (leg 40, D48) -----------------------------------------

    /// The percent-band fixture: a 50%-width band whose fill spans half the
    /// viewport width — the geometry a window resize must follow.
    const PERCENT_HTML: &str = "<style>body { margin: 0 } \
        div { width: 50%; height: 40px; background: #f00 }</style><div></div>";

    #[test]
    fn should_relayout_the_page_at_the_resized_width() {
        let mut app = app_over(PERCENT_HTML);
        // At the built 640 px width: the band spans x 0..319 (320 px).
        assert_eq!(
            app.framebuffer.pixel(300, 10),
            Some(Color::new(255, 0, 0, 255))
        );
        assert_eq!(app.framebuffer.pixel(340, 10), Some(Color::WHITE));
        // Resize to 320 px: 50% = 160 px — the band stops at 159.
        app.apply_resize(320, 360);
        assert_eq!(
            app.framebuffer.pixel(150, 10),
            Some(Color::new(255, 0, 0, 255))
        );
        assert_eq!(app.framebuffer.pixel(170, 10), Some(Color::WHITE));
        // The canvas followed the surface: a pixel beyond the new 320-wide
        // raster no longer exists.
        assert_eq!(app.framebuffer.pixel(340, 10), None);
        // Grow past the built width: 50% of 1280 = 640 px.
        app.apply_resize(1280, 360);
        assert_eq!(
            app.framebuffer.pixel(600, 10),
            Some(Color::new(255, 0, 0, 255))
        );
        assert_eq!(app.framebuffer.pixel(660, 10), Some(Color::WHITE));
        // The canvas grew with the surface (a pixel outside the old 640-wide
        // raster's extent now exists).
        assert_eq!(app.framebuffer.pixel(1000, 10), Some(Color::WHITE));
    }

    #[test]
    fn should_reclamp_the_scroll_offset_when_the_viewport_grows_past_the_content() {
        // Five 100 px bands (500 px of content) in a 360 px viewport: End
        // scrolls to the 140 px maximum; growing the viewport past the
        // content re-clamps the offset to 0 (the D37 clamp follows D48).
        let html = "<style>body { margin: 0 } div { width: 640px; height: 100px }</style>\
                    <div></div><div></div><div></div><div></div><div></div>";
        let mut app = app_over(html);
        app.apply_key(&Key::Named(NamedKey::End));
        assert_eq!(app.scroll.offset(), 140.0, "End jumps to the bottom");
        app.apply_resize(640, 600);
        assert_eq!(app.scroll.offset(), 0.0, "the taller viewport re-clamps");
        // The raster followed the new canvas height (the canvas clear shows
        // below the content).
        assert_eq!(app.framebuffer.pixel(10, 500), Some(Color::WHITE));
    }

    #[test]
    fn should_map_clicks_one_to_one_after_a_resize() {
        // After resizing to 1280x720 the canvas matches the surface: window
        // px map onto document px directly (no stretch). The margin-100
        // link's fragment sits at (100, 100).
        let html = "<style>div { margin: 100px }</style><div><a href=\"basic.html\">AB</a></div>";
        let mut app = app_over(html);
        app.apply_resize(1280, 720);
        app.cursor = Some(PhysicalPosition::new(105.0, 108.0));
        app.apply_click();
        assert!(
            app.focus.focused().is_some(),
            "the click hits the link's fragment 1:1 (path {:?})",
            app.focus.focused()
        );
    }

    #[test]
    fn should_keep_the_focus_across_a_resize() {
        // The ring fixture: the margin-20 link's fragment stays at (20, 20)
        // at any width — focus and ring survive the resize re-layout.
        let html = "<style>div { margin: 20px }</style><div><a href=\"basic.html\">AB</a></div>";
        let mut app = app_over(html);
        app.cursor = Some(PhysicalPosition::new(25.0, 28.0));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the link focuses");
        app.apply_resize(800, 360);
        assert!(app.focus.focused().is_some(), "focus survives the resize");
        let ring = Color::new(0, 95, 204, 255);
        assert_eq!(
            app.framebuffer.pixel(19, 19),
            Some(ring),
            "the ring still paints at the fragment (the layout did not move)"
        );
    }

    #[test]
    fn should_keep_the_last_frame_on_a_degenerate_resize() {
        // A 0x0 size (e.g. minimized): the surface updates, but the page,
        // canvas, and framebuffer stay; clicks map onto nothing.
        let mut app = app_over(PERCENT_HTML);
        assert_eq!(
            app.framebuffer.pixel(10, 10),
            Some(Color::new(255, 0, 0, 255))
        );
        app.apply_resize(0, 0);
        assert_eq!(app.surface, (0, 0));
        assert_eq!(
            app.framebuffer.pixel(10, 10),
            Some(Color::new(255, 0, 0, 255)),
            "the last frame stays"
        );
        app.cursor = Some(PhysicalPosition::new(5.0, 5.0));
        app.apply_click();
        assert_eq!(
            app.focus.focused(),
            None,
            "a degenerate surface maps to no hit"
        );
    }

    // --- Link navigation (leg 60, D68) ---------------------------------------

    /// One recorded request's facts: `(url, Cookie header, method, body,
    /// Content-Type header, Origin header, all header pairs)` — leg 63
    /// (D71) extended the D68 pair with the request shape the
    /// form-submission tests read; leg 73 (D81) added the Origin header
    /// the cross-origin policy rides; leg 81 (D89) added the full header
    /// list the request-header seam rides.
    type NavRequestFacts = (
        String,
        Option<String>,
        String,
        Vec<u8>,
        Option<String>,
        Option<String>,
        Vec<(String, String)>,
    );

    /// The navigation mock's shared request recorder: request facts in
    /// request order. The handle lives outside the mock so a test reads
    /// it while the navigation surface owns the connector.
    type NavCaptured = Arc<Mutex<Vec<NavRequestFacts>>>;

    /// Navigation-surface test double: canned responses keyed by the exact
    /// request URL + request recorder (the D66 mock shape; the seam is
    /// `Send + Sync`).
    struct NavMock {
        responses: BTreeMap<String, Vec<u8>>,
        captured: NavCaptured,
    }

    /// Builds a 200 response carrying `Set-Cookie` headers (the
    /// cookie-persistence test shape — D80).
    fn cookie_response(body: &str, cookies: &[&str]) -> Vec<u8> {
        let mut out = b"HTTP/1.1 200 OK\r\n".to_vec();
        for cookie in cookies {
            out.extend_from_slice(format!("Set-Cookie: {cookie}\r\n").as_bytes());
        }
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
        out
    }

    impl NavMock {
        /// Builds the mock; the second element is the recorder handle.
        fn new(pages: &[(&str, &str)]) -> (Arc<Self>, NavCaptured) {
            let raw: Vec<(&str, Vec<u8>)> = pages
                .iter()
                .map(|(url, body)| (*url, http_response(body)))
                .collect();
            Self::new_raw(&raw)
        }

        /// Builds the mock over raw response bytes (the cookie-persistence
        /// tests serve `Set-Cookie` headers — D80).
        fn new_raw(pages: &[(&str, Vec<u8>)]) -> (Arc<Self>, NavCaptured) {
            let captured: NavCaptured = Arc::new(Mutex::new(Vec::new()));
            let mock = Arc::new(Self {
                responses: pages
                    .iter()
                    .map(|(url, bytes)| ((*url).to_string(), bytes.clone()))
                    .collect(),
                captured: captured.clone(),
            });
            (mock, captured)
        }
    }

    impl rowser_net::Connector for NavMock {
        fn exchange(&self, request: &rowser_net::Request) -> Result<Vec<u8>, rowser_net::NetError> {
            let url = request.url.to_string();
            let cookie = request.header("cookie").map(str::to_string);
            let method = request.method.to_string();
            let body = request.body.clone();
            let content_type = request.header("content-type").map(str::to_string);
            let origin = request.header("origin").map(str::to_string);
            let headers = request.headers.clone();
            self.captured
                .lock()
                .expect("the recorder mutex is not poisoned")
                .push((
                    url.clone(),
                    cookie,
                    method,
                    body,
                    content_type,
                    origin,
                    headers,
                ));
            self.responses.get(&url).cloned().ok_or_else(|| {
                rowser_net::NetError::Connector(format!("no canned response for {url}"))
            })
        }
    }

    /// One raw `200 OK` response over `body`.
    fn http_response(body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    /// Builds a 200 response carrying the given header pairs (the
    /// cross-origin policy test shape — D81: the ACAO/ACAC/Set-Cookie
    /// headers ride the raw bytes; the `cookie_response` sibling carries
    /// Set-Cookie only).
    fn headered_response(body: &str, headers: &[(&str, &str)]) -> Vec<u8> {
        let mut out = b"HTTP/1.1 200 OK\r\n".to_vec();
        for (name, value) in headers {
            out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
        out
    }

    /// Builds a windowed app over `html` with a navigation surface injected
    /// (the D68 seam — the mock connector serves the canned pages) and the
    /// document's base URL. The store is injected (D137 — the recording
    /// site rides it; the real profile never sees test writes).
    fn app_navigating(html: &str, mock: Arc<NavMock>, base_url: Option<Url>) -> WindowApp {
        let mut app = app_over_with(html, None, Some(memory_store()), BTreeMap::new());
        app.navigation = Some(Navigation::new(mock));
        app.base_url = base_url;
        app
    }

    /// Builds a windowed app over `html` with a navigation surface
    /// injected **before** the script surface builds (the D133 G1 shape —
    /// the page-load external-script fetch rides the mock's canned
    /// bodies) and the document's base URL (the realm binding + the
    /// script-src resolution base). The store is injected (D137 — the
    /// recording site rides it; the real profile never sees test writes).
    fn app_navigating_at_build(html: &str, mock: Arc<NavMock>, base_url: Option<Url>) -> WindowApp {
        let url = base_url.clone();
        app_over_with_navigation(
            html,
            url.as_ref(),
            Some(memory_store()),
            BTreeMap::new(),
            Some(Navigation::new(mock)),
            base_url,
        )
    }

    /// Builds a windowed app over `html` with a **bound** realm (the
    /// document URL seeds the history stack — the D94 posture, so the
    /// `location` surface resolves against it) and a navigation surface
    /// (the mock serves the canned pages) — the D95 location-navigation
    /// test shape. [`app_navigating`] builds an unbound realm (the link
    /// navigation tests never read `location`), so the location tests
    /// ride this sibling. The store is injected (D137 — the recording
    /// site rides it; the real profile never sees test writes).
    fn app_location_navigating(html: &str, mock: Arc<NavMock>, base_url: Url) -> WindowApp {
        let mut app = app_over_with(html, Some(&base_url), Some(memory_store()), BTreeMap::new());
        app.navigation = Some(Navigation::new(mock));
        app.base_url = Some(base_url);
        app
    }

    /// Collects every text node in document order — the navigation tests'
    /// assertion surface: which document the window presents.
    fn document_text(document: &rowser_dom::Document) -> String {
        fn walk(node: &rowser_dom::Node, out: &mut String) {
            match node {
                rowser_dom::Node::Text(text) => out.push_str(&text.text),
                rowser_dom::Node::Element(element) => {
                    for child in &element.children {
                        walk(child, out);
                    }
                }
                rowser_dom::Node::Doctype(_) | rowser_dom::Node::Comment(_) => {}
            }
        }
        let mut out = String::new();
        for node in &document.children {
            walk(node, &mut out);
        }
        out
    }

    #[test]
    fn should_navigate_when_clicking_an_absolute_link() {
        let (mock, _captured) = NavMock::new(&[("http://nav.test/b.html", "<b>BC</b>")]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string).as_deref(),
            Some("http://nav.test/b.html"),
            "the click navigated and the base URL tracks the page"
        );
        let page = app.page.expect("the presented page must exist");
        assert_eq!(document_text(page.document()), "BC", "page B is presented");
        assert_eq!(app.scroll.offset(), 0.0, "navigation resets the scroll");
    }

    #[test]
    fn should_seed_the_history_stack_from_the_document_url() {
        // D94: the realm's history stack seeds from the document URL —
        // a relative pushState url resolves against it (the D65 rules).
        let mut app = app_over_with(
            "<body></body>",
            Some(&Url::parse("http://nav.test/a/page").expect("the test url parses")),
            Some(memory_store()),
            BTreeMap::new(),
        );
        app.script
            .as_mut()
            .expect("the app owns a script surface")
            .evaluate(
                "history.pushState(null, '', 'next.html'); \
                 window.__entry = \
                     history.__rowser_script_history_stack[1].__rowser_script_history_entry_url; \
                 window.__len = history.length;",
            )
            .expect("valid source");
        assert_eq!(
            realm_flag(&mut app, "__entry"),
            rowser_script::ScriptValue::String("http://nav.test/a/next.html".to_owned())
        );
        assert_eq!(
            realm_flag(&mut app, "__len"),
            rowser_script::ScriptValue::Number(2.0)
        );
    }

    #[test]
    fn should_reseed_the_history_on_a_navigation() {
        // D94 + the D79 posture: the realm restarts per navigation — the
        // fresh realm's history seeds from the final URL with a single
        // entry (the app-side session stack is the recorded future shape).
        let (mock, _captured) = NavMock::new(&[("http://nav.test/b.html", "<b>BC</b>")]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        app.script
            .as_mut()
            .expect("the app owns a script surface")
            .evaluate(
                "window.__len = history.length; \
                 window.__entry = \
                     history.__rowser_script_history_stack[0].__rowser_script_history_entry_url;",
            )
            .expect("valid source");
        assert_eq!(
            realm_flag(&mut app, "__len"),
            rowser_script::ScriptValue::Number(1.0),
            "the fresh realm's history restarts with a single entry"
        );
        assert_eq!(
            realm_flag(&mut app, "__entry"),
            rowser_script::ScriptValue::String("http://nav.test/b.html".to_owned()),
            "the final URL seeds the fresh realm's entry"
        );
    }

    #[test]
    fn should_resolve_a_relative_link_against_the_base_url() {
        let (mock, captured) = NavMock::new(&[("http://nav.test/dir/b.html", "<b>BC</b>")]);
        let mut app = app_navigating(
            "<a href=\"b.html\">AB</a>",
            mock,
            Some(Url::parse("http://nav.test/dir/a.html").unwrap()),
        );
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string).as_deref(),
            Some("http://nav.test/dir/b.html"),
            "the relative href resolved against the base"
        );
        let requests = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, "http://nav.test/dir/b.html");
    }

    #[test]
    fn should_replace_the_presented_page_when_navigation_fails() {
        // The mock serves nothing: the fetch fails. The D151 posture
        // rides: the error page presents over the old page (the window
        // survives; the failure becomes visible — the browser shape).
        // The pre-D151 shape kept the presented page (the D26-era
        // posture — the failure stayed on stderr only).
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = app_navigating(
            "<a href=\"http://nav.test/b.html\">AB</a>",
            mock,
            Some(Url::parse("http://nav.test/a.html").unwrap()),
        );
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(app.base_url, None, "the error page carries no base URL");
        let page = app.page.expect("the presented page must exist");
        assert_ne!(
            document_text(page.document()),
            "AB",
            "the old page no longer survives the failed navigation"
        );
    }

    #[test]
    fn should_not_fetch_a_relative_link_without_a_base_url() {
        // The v0 file/default-page entries have no URL (D68): a relative
        // href fail-closes — no fetch, the page survives.
        let (mock, captured) = NavMock::new(&[("http://nav.test/b.html", "<b>BC</b>")]);
        let mut app = app_navigating("<a href=\"b.html\">AB</a>", mock, None);
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(app.base_url, None, "no navigation happened");
        let requests = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone();
        assert!(requests.is_empty(), "the relative href was not fetched");
        let page = app.page.expect("the presented page must exist");
        assert_eq!(
            document_text(page.document()),
            "AB",
            "page A is still presented"
        );
    }

    // --- URL entry (leg 61, D69) ---------------------------------------------

    #[test]
    fn should_fail_fast_when_the_url_entry_fetch_fails() {
        // The URL entry fetches before the event loop starts (the D36
        // discipline, leg 61/D69): an unreachable URL fails with a clear
        // error and never consumes a window. Offline-deterministic — a
        // bound-then-dropped listener refuses the connection (the D67
        // connect-refused shape); no display needed.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let err = run(
            None,
            None,
            Some(&url),
            0.0,
            false,
            false,
            false,
            false,
            None,
            false,
            None,
            None,
        )
        .expect_err("an unreachable URL must fail the run");
        assert!(matches!(err, WindowError::Navigation(_)), "got {err:?}");
    }

    #[test]
    fn should_fetch_the_url_entry_document_and_track_its_final_url() {
        // The mock connector serves the document (the D68 NavMock shape):
        // the page builds over the fetched body, and the final URL rides
        // back as the base URL the D68 click→navigate wiring resolves
        // hrefs against.
        let (mock, _captured) = NavMock::new(&[("http://entry.test/", "<b>AB</b>")]);
        let mut navigation = Navigation::new(mock);
        let url = Url::parse("http://entry.test/").unwrap();
        let resolved =
            resolve_url_page(&url, &mut navigation, 0.0).expect("the canned page must fetch");
        assert_eq!(
            document_text(resolved.page.document()),
            "AB",
            "the fetched document is presented"
        );
        assert_eq!(resolved.scroll.offset(), 0.0);
        assert_eq!(
            resolved.final_url, url,
            "the final URL tracks the fetched document"
        );
        assert!(
            resolved.csp.is_none() && resolved.csp_report_only.is_none(),
            "the document carries no policy"
        );
    }

    #[test]
    fn should_deliver_the_url_entry_document_csp_policy() {
        // The URL-entry path (D69) delivers the document's policy too —
        // the header rides the navigation result into the windowed state
        // (the D82 delivery shape; the click-navigation path rides
        // `apply_navigated_result`).
        let (mock, _captured) = NavMock::new_raw(&[(
            "http://entry.test/",
            headered_response(
                "<b>AB</b>",
                &[("Content-Security-Policy", "default-src 'self'")],
            ),
        )]);
        let mut navigation = Navigation::new(mock);
        let url = Url::parse("http://entry.test/").unwrap();
        let resolved =
            resolve_url_page(&url, &mut navigation, 0.0).expect("the canned page must fetch");
        assert!(
            resolved.csp.is_some(),
            "the URL entry delivers the enforce policy"
        );
        assert!(
            resolved.csp_report_only.is_none(),
            "the document carries no report-only"
        );
    }

    // --- Session restore (leg 142, C9) ---------------------------------------
    //
    // The bare-launch restore: the newest recorded visit is the session's
    // restore candidate (the D136 visit store — the recording sites' newest
    // row is the last presented page; the listing entries record no visit,
    // so an internal listing never becomes the anchor). The decision gates
    // fail closed to the default page; the fetch attempt rides the URL
    // entry's tested shape (the D69 `resolve_url_page` + the D68 NavMock).

    #[test]
    fn should_restore_the_newest_visit_when_a_session_exists() {
        // The newest visit is the restore candidate — the recording sites
        // present pages newest-last, so the newest row is the last page the
        // session presented (the D138 listing order's sibling read).
        let store = memory_store();
        seed_visit(&store, "http://older.test/", "older.test", None, 1000);
        seed_visit(&store, "http://newer.test/", "newer.test", None, 2000);
        let url = session_restore_candidate(Some(&store)).expect("the session must restore");
        assert_eq!(url.to_string(), "http://newer.test/");
    }

    #[test]
    fn should_return_none_when_the_visit_store_is_absent() {
        // The absent store is silent (the open already reported — the
        // D26 posture; the listing entries' sibling shape).
        assert!(session_restore_candidate(None).is_none());
    }

    #[test]
    fn should_return_none_when_no_visit_is_recorded() {
        // The first-launch shape — no report, the default page presents
        // (the D80 cookie-file missing-file posture's sibling).
        let store = memory_store();
        assert!(session_restore_candidate(Some(&store)).is_none());
    }

    #[test]
    fn should_return_none_when_the_newest_visit_url_is_malformed() {
        // The defensive gate — the recording sites write parsed urls only;
        // a malformed row is corrupted-profile data (the D56 class —
        // silent, the empty-host gate's sibling).
        let store = memory_store();
        seed_visit(&store, "not a url", "not a url", None, 1000);
        assert!(session_restore_candidate(Some(&store)).is_none());
    }

    #[test]
    fn should_restore_the_newest_visit_through_the_navigation_surface() {
        // The decision + the fetch ride together: the candidate url fetches
        // through the D69 surface shape (the D68 NavMock — offline
        // deterministic), and the fetched document becomes the restored
        // page (the URL entry's tested resolution shape).
        let store = memory_store();
        seed_visit(&store, "http://restore.test/", "restore.test", None, 1000);
        let url = session_restore_candidate(Some(&store)).expect("the session must restore");
        let (mock, _captured) = NavMock::new(&[("http://restore.test/", "<b>AB</b>")]);
        let mut navigation = Navigation::new(mock);
        let resolved =
            resolve_url_page(&url, &mut navigation, 0.0).expect("the canned page must fetch");
        assert_eq!(
            document_text(resolved.page.document()),
            "AB",
            "the restored page is the fetched document"
        );
        assert_eq!(resolved.final_url, url);
    }

    #[test]
    fn should_read_the_homepage_candidate_from_the_store() {
        // The homepage decision (leg 153, D161 — features.md C11): the
        // settings store's `homepage` value is the bare launch's
        // new-session candidate (the restore wins when a session
        // exists — the D150 posture; the homepage rides when the
        // session produced nothing).
        let store = memory_store();
        seed_setting(&store, "homepage", "http://home.test/");
        let url = homepage_candidate(Some(&store)).expect("the homepage must ride");
        assert_eq!(url.to_string(), "http://home.test/");
    }

    #[test]
    fn should_return_none_when_the_homepage_is_unset_or_absent() {
        // The unset/absent gates (the D161 postures): the unset setting
        // is the normal shape (silent — the default page presents); the
        // absent store is silent (the open already reported).
        let store = memory_store();
        assert!(
            homepage_candidate(Some(&store)).is_none(),
            "the unset setting produces no candidate"
        );
        assert!(
            homepage_candidate(None).is_none(),
            "the absent store is silent"
        );
    }

    #[test]
    fn should_return_none_when_the_homepage_is_malformed_or_blank() {
        // The malformed/blank gates (the D161 postures): the setting is
        // user input — a malformed url reports (the D26 posture); the
        // blank value is corrupted-profile data (the D160 write removes
        // empty values — the defensive trim gate's sibling).
        let store = memory_store();
        seed_setting(&store, "homepage", "not a url");
        assert!(
            homepage_candidate(Some(&store)).is_none(),
            "the malformed value produces no candidate"
        );
        seed_setting(&store, "homepage", "   ");
        assert!(
            homepage_candidate(Some(&store)).is_none(),
            "the blank value produces no candidate"
        );
    }

    // --- Form submission (leg 63, D71) ---------------------------------------
    //
    // The windowed form path: implicit submission (Enter in a text input),
    // submit-button activation (click + keyboard), the form-data collection
    // over the laid-out tree, and the request riding the D68 navigation
    // surface (GET query / POST body).

    /// Builds a windowed app over `html` with the navigation surface
    /// injected and the document's base URL (the form-submission fixture
    /// shape — the D68 `app_navigating` seam).
    fn form_app(
        html: &str,
        base: Option<&str>,
        pages: &[(&str, &str)],
    ) -> (WindowApp, NavCaptured) {
        let (mock, captured) = NavMock::new(pages);
        let base = base
            .map(Url::parse)
            .transpose()
            .expect("the base must parse");
        let app = app_navigating(html, mock, base);
        (app, captured)
    }

    /// Reads the recorded requests out of a nav capture handle.
    fn recorded(captured: &NavCaptured) -> Vec<NavRequestFacts> {
        captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .clone()
    }

    #[test]
    fn should_submit_a_get_form_when_enter_is_pressed_in_its_text_input() {
        // The search-form shape: Enter in the focused text input submits
        // the enclosing form — the query carries the encoded value (space
        // → +), the request is a GET, and the fetched page rebuilds.
        let (mut app, captured) = form_app(
            "<body><form action=\"/search\"><input name=\"q\" value=\"ada lovelace\"></form></body>",
            Some("http://form.test/page"),
            &[("http://form.test/search?q=ada+lovelace", "<b>RESULTS</b>")],
        );
        // Click inside the input's value run (the form block sits at the
        // body's pen; the measured run spans x 0..4.8 — the D39
        // measure-before-derive discipline): it focuses.
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the input focuses");
        app.apply_key(&Key::Named(NamedKey::Enter));
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the form submitted");
        assert_eq!(requests[0].0, "http://form.test/search?q=ada+lovelace");
        assert_eq!(requests[0].2, "GET", "the method defaults to GET");
        assert!(requests[0].3.is_empty(), "a GET carries no body");
        // The fetched page rebuilt over the submission.
        let page = app.page.expect("the presented page must exist");
        assert_eq!(document_text(page.document()), "RESULTS");
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string).as_deref(),
            Some("http://form.test/search?q=ada+lovelace"),
            "the base URL tracks the submitted page"
        );
    }

    #[test]
    fn should_not_submit_when_enter_is_pressed_in_an_input_outside_a_form() {
        // The common page shape: a formless input's Enter does nothing
        // (the normal case — no fetch, no noise).
        let (mut app, captured) = form_app(
            "<body><input name=\"q\" value=\"x\"></body>",
            Some("http://form.test/page"),
            &[("http://form.test/page?q=x", "X")],
        );
        // The measured run spans x 0..4.8 (the D39 discipline).
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(
            recorded(&captured).is_empty(),
            "a formless input submits nothing"
        );
        let page = app.page.expect("the presented page must exist");
        assert_eq!(document_text(page.document()), "", "the page survives");
    }

    #[test]
    fn should_not_submit_a_textarea_on_enter() {
        // Parity: Enter in a textarea never submits (it inserts a newline
        // in a browser — newline insertion is a recorded editing gap, so
        // the key stays inert here).
        let (mut app, captured) = form_app(
            "<body><form action=\"/s\"><textarea name=\"t\"></textarea></form></body>",
            Some("http://form.test/page"),
            &[("http://form.test/s?t=x", "X")],
        );
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(
            recorded(&captured).is_empty(),
            "a textarea's Enter is inert"
        );
    }

    #[test]
    fn should_submit_with_the_edited_value() {
        // The edited value rides the submission: typing into the focused
        // input edits it (the D24 seam), and Enter submits the edited
        // value, not the attribute's seed.
        let (mut app, captured) = form_app(
            "<body><form action=\"/s\"><input name=\"q\" value=\"ab\"></form></body>",
            Some("http://form.test/page"),
            &[("http://form.test/s?q=abc", "X")],
        );
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Character("c".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].0, "http://form.test/s?q=abc",
            "the edited value submitted"
        );
    }

    #[test]
    fn should_submit_the_live_toggle_states_of_its_controls() {
        // The live form state rides the submission: a clicked checkbox
        // checks, a clicked radio checks, and the implicit Enter collects
        // both plus the seed-valued text input.
        // Geometry (the D39 measure-before-derive discipline — the probe
        // dump settles it): the checkbox run "on" spans x 0..9.6, the
        // radio run "2" x 9.6..14.4, the input run "z" x 14.4..19.2.
        let (mut app, captured) = form_app(
            "<body><form action=\"/s\"><input type=\"checkbox\" name=\"c\">\
             <input type=\"radio\" name=\"r\" value=\"2\">\
             <input name=\"q\" value=\"z\"></form></body>",
            Some("http://form.test/page"),
            &[("http://form.test/s?c=on&r=2&q=z", "X")],
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_click(); // The checkbox: focus + toggle (checked).
        app.cursor = Some(PhysicalPosition::new(11.0, 8.0));
        app.apply_click(); // The radio: focus + check.
        app.cursor = Some(PhysicalPosition::new(16.0, 8.0));
        app.apply_click(); // The text input: focus.
        app.apply_key(&Key::Named(NamedKey::Enter));
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].0, "http://form.test/s?c=on&r=2&q=z",
            "the live toggle states + the seed value collected"
        );
    }

    #[test]
    fn should_submit_when_clicking_a_submit_button() {
        // The explicit shape: a `<button>` (the HTML default type is
        // submit) submits its form — its click dispatches first (the D68
        // ordering posture), then the submission rides. A nameless form
        // collects no data: the GET carries no query.
        let (mut app, captured) = form_app(
            "<body><form action=\"/s\"><button>Go</button></form></body>",
            Some("http://form.test/page"),
            &[("http://form.test/s", "<b>DONE</b>")],
        );
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the button click submitted");
        assert_eq!(requests[0].0, "http://form.test/s", "no data: no query");
        let page = app.page.expect("the presented page must exist");
        assert_eq!(document_text(page.document()), "DONE");
    }

    #[test]
    fn should_not_submit_when_clicking_a_non_submit_button() {
        // A `<button type="button">` dispatches its click but submits
        // nothing (the D64 semantics stand — the form path reads the type).
        let (mut app, captured) = form_app(
            "<body><form action=\"/s\"><button type=\"button\">Go</button></form></body>",
            Some("http://form.test/page"),
            &[("http://form.test/s", "X")],
        );
        // The button's element id: document order body 0, form 1, button 2.
        app.script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate(
                "document.querySelectorAll('button')[0].addEventListener('click', function () { \
                 window.__hits = (window.__hits || 0) + 1; });",
            )
            .expect("the registration evaluates");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "the click dispatched"
        );
        assert!(
            recorded(&captured).is_empty(),
            "a non-submit button submits nothing"
        );
    }

    #[test]
    fn should_submit_when_clicking_an_input_submit() {
        // `<input type="submit">` is a submit button too: its click
        // dispatches (the run carries its value text) and submits.
        let (mut app, captured) = form_app(
            "<body><form action=\"/s\"><input type=\"submit\" value=\"Go\"></form></body>",
            Some("http://form.test/page"),
            &[("http://form.test/s", "X")],
        );
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the input-submit click submitted");
        assert_eq!(requests[0].0, "http://form.test/s");
    }

    #[test]
    fn should_submit_the_focused_submit_button_on_enter() {
        // The keyboard shape (the D64/D70 ordering posture): Enter on the
        // focused submit button dispatches its click and submits — the
        // activation mirrors the click path. The method gate fail-closes
        // the submission (no navigation — the D151 posture replaces the
        // realm on a failed submission, so the gate is the failing shape
        // that keeps both activations in the same realm's click counter).
        let (mut app, captured) = form_app(
            "<body><form action=\"/s\" method=\"weird\"><button id=\"go\">Go</button></form></body>",
            Some("http://form.test/page"),
            &[],
        );
        register_click_counter(&mut app, "go");
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click(); // Click: dispatch (hit 1) + the method-gated fail-close.
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "the clicking click dispatched"
        );
        app.apply_key(&Key::Named(NamedKey::Enter)); // Enter: dispatch + gated attempt.
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(2.0),
            "Enter activated the focused submit button"
        );
        assert!(
            recorded(&captured).is_empty(),
            "the method gate fail-closed both submissions"
        );
        let page = app.page.expect("the presented page must exist");
        assert_eq!(document_text(page.document()), "Go", "the page survived");
    }

    #[test]
    fn should_post_when_the_form_method_is_post() {
        // The POST shape: the body rides the request (encoded), the
        // content type names the encoding, and the URL carries no query.
        // The method attribute is case-insensitive — "POST" rides.
        let (mut app, captured) = form_app(
            "<body><form action=\"/s\" method=\"POST\"><input name=\"q\" value=\"x\">\
             <button>Go</button></form></body>",
            Some("http://form.test/page"),
            &[("http://form.test/s", "X")],
        );
        app.cursor = Some(PhysicalPosition::new(8.0, 8.0));
        // The button's run sits after the input's (measured): the input's
        // "x" spans x 0..4.8, the button's "Go" x 4.8..14.4.
        app.apply_click();
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the button click submitted");
        assert_eq!(requests[0].0, "http://form.test/s", "no query on a POST");
        assert_eq!(requests[0].2, "POST");
        assert_eq!(requests[0].3, b"q=x", "the encoded body rides");
        assert_eq!(
            requests[0].4.as_deref(),
            Some("application/x-www-form-urlencoded")
        );
    }

    #[test]
    fn should_submit_to_the_document_url_when_the_form_has_no_action() {
        // HTML: a form without `action` submits to the current document
        // URL — the base URL carries the query.
        let (mut app, captured) = form_app(
            "<body><form><input name=\"q\" value=\"x\"></form></body>",
            Some("http://form.test/page"),
            &[("http://form.test/page?q=x", "X")],
        );
        // The measured run spans x 0..4.8 (the D39 discipline).
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Named(NamedKey::Enter));
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, "http://form.test/page?q=x");
    }

    #[test]
    fn should_not_submit_a_form_without_action_or_base() {
        // Fail closed: no action and no base URL — nothing to submit to
        // (reported; the window survives — the D26 degrade policy).
        let (mut app, captured) = form_app(
            "<body><form><input name=\"q\" value=\"x\"></form></body>",
            None,
            &[("http://form.test/x", "X")],
        );
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(
            recorded(&captured).is_empty(),
            "nowhere to submit: no fetch"
        );
        let page = app.page.expect("the presented page must exist");
        assert_eq!(document_text(page.document()), "", "the page survives");
    }

    #[test]
    fn should_not_submit_without_a_navigation_surface() {
        // The D68 recorded v0 state extends: without a navigation surface
        // (the file/default entries), a submission is a no-op — the check
        // comes first so a file-based page never reports noise for forms
        // it cannot submit.
        let mut app =
            app_over("<body><form action=\"/s\"><input name=\"q\" value=\"x\"></form></body>");
        // The measured run spans x 0..4.8 (the D39 discipline).
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Named(NamedKey::Enter));
        let page = app.page.expect("the presented page must exist");
        assert_eq!(document_text(page.document()), "", "the page survives");
        assert!(
            app.focus.focused().is_some(),
            "the focus survives the inert submission"
        );
    }

    #[test]
    fn should_collect_only_the_submitting_forms_controls() {
        // The membership token: two forms share the action, but only the
        // submitting form's controls collect (the parser-assigned form id
        // keeps them distinct).
        let (mut app, captured) = form_app(
            "<body><form action=\"/s\"><input name=\"a\" value=\"1\"></form>\
             <form action=\"/s\"><input name=\"b\" value=\"2\"></form></body>",
            Some("http://form.test/page"),
            &[("http://form.test/s?a=1", "X")],
        );
        // The first form's input run sits at the body's pen (measured:
        // x 0..4.8 — the D39 discipline).
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Named(NamedKey::Enter));
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].0, "http://form.test/s?a=1",
            "only the submitting form's control collected"
        );
    }

    // --- The storage consumer chain (leg 71, D79) ---------------------------
    //
    // The windowed path wires the realm's `localStorage`/`sessionStorage`
    // globals to the `rowser-storage` store: the binding preloads the
    // origin's entries, the page-load checkpoint and the tick drain the
    // realm's queued writes, and the session map rides the app across
    // same-tab navigations.

    /// The in-memory store shape the storage tests drive and the
    /// navigation fixtures inject (no FS — AGENTS.md; the profile-dir
    /// FS boundary rides the real runs). D137: the recording site
    /// rides the store the app holds — the injected store keeps the
    /// suite off the developer's real profile (the D79 lazy-open
    /// posture would otherwise let every run write it).
    fn memory_store() -> Storage {
        Storage::open_in_memory().expect("the in-memory store opens")
    }

    #[test]
    fn should_bind_the_storage_globals_for_an_http_page() {
        // The origin production: the document URL's origin binds the
        // globals, and the store's entries preload into the mirror.
        let store = memory_store();
        store
            .set("http://nav.test", "token", "abc")
            .expect("the seed write lands");
        let url = Url::parse("http://nav.test/page").expect("the url parses");
        let mut app = app_over_with(
            "<body><p>x</p></body>",
            Some(&url),
            Some(store),
            BTreeMap::new(),
        );
        assert_eq!(
            app.storage_origin.as_deref(),
            Some("http://nav.test"),
            "the realm bound the url's origin"
        );
        let token = app
            .script
            .as_mut()
            .expect("the script surface")
            .evaluate("localStorage.getItem('token')")
            .expect("valid source");
        assert_eq!(
            token,
            rowser_script::ScriptValue::String("abc".to_owned()),
            "the store's entries preload into the mirror"
        );
    }

    #[test]
    fn should_report_no_storage_globals_for_a_file_page() {
        // The file/default-page posture: no origin, no globals — the
        // tick's drain is a graceful no-op (the unbound realm).
        let mut app = app_over("<body><p>x</p></body>");
        assert_eq!(app.storage_origin, None);
        assert!(
            app.storage.is_none(),
            "a file/default page never opens the store (no origin to bind)"
        );
        let typeof_storage = app
            .script
            .as_mut()
            .expect("the script surface")
            .evaluate("typeof localStorage")
            .expect("valid source");
        assert_eq!(
            typeof_storage,
            rowser_script::ScriptValue::String("undefined".to_owned())
        );
    }

    #[test]
    fn should_apply_an_inline_script_write_to_the_store_at_page_load() {
        // The page-load checkpoint drain: the inline script's write is
        // synchronously visible in the mirror and lands in the store
        // before the loop's first tick.
        let store = memory_store();
        let url = Url::parse("http://nav.test/page").expect("the url parses");
        let mut app = app_over_with(
            "<body><script>localStorage.setItem('early', 'v'); \
             window.__seen = localStorage.getItem('early');</script></body>",
            Some(&url),
            Some(store),
            BTreeMap::new(),
        );
        assert_eq!(
            realm_flag(&mut app, "__seen"),
            rowser_script::ScriptValue::String("v".to_owned()),
            "the mirror is synchronous"
        );
        let storage = app.storage.as_ref().expect("the store opened");
        assert_eq!(
            storage
                .get("http://nav.test", "early")
                .expect("the read lands"),
            Some("v".to_owned()),
            "the page-load drain landed the write"
        );
    }

    #[test]
    fn should_apply_a_timer_write_at_the_tick() {
        // The tick drain: a timer callback's write queues, and the same
        // tick's drain pass applies it (the tick order: timers → fetch →
        // storage → jobs).
        let store = memory_store();
        let url = Url::parse("http://nav.test/page").expect("the url parses");
        let mut app = app_over_with(
            "<body><script>setTimeout(function () { \
             localStorage.setItem('later', 'yes'); }, 10);</script></body>",
            Some(&url),
            Some(store),
            BTreeMap::new(),
        );
        app.tick_scripts_at(10);
        let storage = app.storage.as_ref().expect("the store opened");
        assert_eq!(
            storage
                .get("http://nav.test", "later")
                .expect("the read lands"),
            Some("yes".to_owned()),
            "the tick's drain applied the timer's write"
        );
    }

    #[test]
    fn should_keep_session_entries_out_of_the_store() {
        // The sessionStorage lifetime: the write rides the app's per-run
        // session map (origin-keyed), never the persisted store.
        let store = memory_store();
        let url = Url::parse("http://nav.test/page").expect("the url parses");
        let app = app_over_with(
            "<body><script>sessionStorage.setItem('s', 'v');</script></body>",
            Some(&url),
            Some(store),
            BTreeMap::new(),
        );
        let storage = app.storage.as_ref().expect("the store opened");
        assert!(
            storage
                .is_empty("http://nav.test")
                .expect("the empty check lands"),
            "the session write never rode the store"
        );
        assert_eq!(
            app.session_storage
                .get("http://nav.test")
                .and_then(|entries| entries.first().cloned()),
            Some(("s".to_owned(), "v".to_owned())),
            "the session map carries the write"
        );
    }

    #[test]
    fn should_carry_storage_across_a_navigation() {
        // The browser shape: page A's writes land (local → the store,
        // session → the map), and page B — a fresh realm over the same
        // origin — preloads both. The session map rides the app across
        // the realm restart.
        let (mock, _captured) = NavMock::new(&[(
            "http://nav.test/b.html",
            "<body><script>window.__k = localStorage.getItem('k'); \
                 window.__s = sessionStorage.getItem('s');</script><b>BC</b></body>",
        )]);
        let url = Url::parse("http://nav.test/page").expect("the url parses");
        let mut app = app_over_with(
            "<body><script>localStorage.setItem('k', 'A'); \
             sessionStorage.setItem('s', 'S');</script>\
             <a href=\"http://nav.test/b.html\">AB</a></body>",
            Some(&url),
            Some(memory_store()),
            BTreeMap::new(),
        );
        app.navigation = Some(Navigation::new(mock));
        app.base_url = Some(url);
        // The anchor's run sits at the body's pen (the scripts produce no
        // runs — the D39-measured shape).
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string).as_deref(),
            Some("http://nav.test/b.html"),
            "the click navigated"
        );
        assert_eq!(
            realm_flag(&mut app, "__k"),
            rowser_script::ScriptValue::String("A".to_owned()),
            "page B preloaded the local entry page A wrote"
        );
        assert_eq!(
            realm_flag(&mut app, "__s"),
            rowser_script::ScriptValue::String("S".to_owned()),
            "page B preloaded the session entry page A wrote"
        );
    }

    #[test]
    fn should_resolve_the_profile_dir_from_its_inputs() {
        // The pure resolution (D79): the override wins; the HOME fallback
        // is the XDG-style shape; blank inputs are filtered; no input is
        // no profile dir (the run degrades without storage).
        assert_eq!(
            resolve_profile_dir(Some("/tmp/override"), Some("/home/x")),
            Some(PathBuf::from("/tmp/override"))
        );
        assert_eq!(
            resolve_profile_dir(None, Some("/home/x")),
            Some(PathBuf::from("/home/x/.local/share/rowser"))
        );
        assert_eq!(
            resolve_profile_dir(Some("  "), Some("/home/x")),
            Some(PathBuf::from("/home/x/.local/share/rowser")),
            "a blank override falls through to HOME"
        );
        assert_eq!(resolve_profile_dir(None, None), None);
        assert_eq!(resolve_profile_dir(None, Some("")), None);
    }

    // --- Cookie disk persistence (leg 72, D80) -------------------------------
    //
    // The jar's file shape on the app side: the URL entry loads the
    // profile cookie file before the first fetch; the save points (link
    // navigation, form submission, the fetch drain, the exit flush) ride
    // the revision gate — an unchanged jar (or a missing cookie path)
    // skips the write. The tests stay FS-free (AGENTS.md): the path-less
    // branches are pure; the file boundary rides rowser-net's integration
    // test.

    #[test]
    fn should_skip_the_cookie_save_without_a_path() {
        // D80: the save gate — a changed jar without a cookie path skips
        // the write quietly (the load already reported the missing
        // directory); an unchanged jar skips regardless.
        let mut jar = CookieJar::new();
        jar.insert(
            "a.test",
            rowser_net::parse_set_cookie("p=1; Max-Age=100", 1_000).expect("parses"),
        );
        assert_eq!(jar.revision(), 1);
        assert_eq!(
            save_cookies_if_changed(&jar, 0, None),
            0,
            "a changed jar without a path skips the save"
        );
        assert_eq!(
            save_cookies_if_changed(&jar, 1, None),
            1,
            "an unchanged jar skips the save"
        );
    }

    #[test]
    fn should_load_an_empty_cookie_jar_without_a_profile_directory() {
        // D80: no profile directory degrades to an empty jar (reported —
        // the run survives; the D26 posture).
        let jar = load_profile_cookies(None);
        assert_eq!(jar.revision(), 0);
        assert!(
            jar.header(&Url::parse("http://a.test/").expect("parses"), 0)
                .is_none()
        );
    }

    // The WPT run-half tests (leg 128): the headless runner's verdict
    // path — the page-load chain + the bounded tick loop + the #summary
    // probe. The NavMock serves the test pages (the D66 shape); the
    // budgets stay small because every shape resolves within a couple of
    // ticks (the budget-exhaustion test is the one bounded wait).

    /// The summary text the harness-shaped page scripts render (the
    /// leg-127 probe's measured shape: the status + the counts ride the
    /// concatenated textContent).
    fn wpt_summary(status: &str, counts: &str) -> String {
        format!("SummaryHarness status: {status}Found 1 tests{counts}")
    }

    /// The raw JS body that renders the summary after a `setTimeout(0)`
    /// — the harness's own completion shape (the load wait + the
    /// next-tick timer sequence, the D134-measured sequence). The
    /// external-script shape rides the same body unwrapped (an external
    /// script's body is raw JS — the D133 slot shape).
    fn wpt_deferred_summary_js(summary: &str) -> String {
        format!(
            "setTimeout(function () {{ \
             var node = document.createElement('div'); \
             node.setAttribute('id', 'summary'); \
             node.textContent = '{summary}'; \
             document.body.appendChild(node); }}, 0);"
        )
    }

    /// The page-script body that renders the summary after a `setTimeout
    /// (0)` — the inline-script shape.
    fn wpt_deferred_summary_page(summary: &str) -> String {
        format!("<script>{}</script>", wpt_deferred_summary_js(summary))
    }

    /// Runs one WPT test over a NavMock-served page at `path`.
    fn run_wpt_test(
        path: &str,
        html: &str,
        budget: Duration,
    ) -> Result<WptRunOutcome, WindowError> {
        let url = Url::parse(&format!("http://wpt.test/{path}")).expect("the test url parses");
        let url_string = url.to_string();
        let (mock, _captured) = NavMock::new(&[(&url_string, &wpt_deferred_summary_page(html))]);
        run_wpt(&url, budget, Navigation::new(mock))
    }

    #[test]
    fn should_run_a_wpt_page_to_a_pass_verdict() {
        // The D131 run-half design end-to-end: the page-load chain runs
        // the script, the tick loop fires its setTimeout(0), the probe
        // reads the rendered summary, the classifier passes it.
        let outcome = run_wpt_test(
            "a.html",
            &wpt_summary("OK", "1 Pass"),
            Duration::from_secs(5),
        )
        .expect("the run resolves");
        assert_eq!(outcome.verdict, WptVerdict::Pass);
        assert!(
            outcome.summary.contains("Harness status: OK"),
            "the probe read the rendered summary ({})",
            outcome.summary
        );
    }

    #[test]
    fn should_run_a_wpt_page_to_a_fail_verdict() {
        let outcome = run_wpt_test(
            "a.html",
            &wpt_summary("OK", "1 Pass1 Fail"),
            Duration::from_secs(5),
        )
        .expect("the run resolves");
        assert_eq!(outcome.verdict, WptVerdict::Fail);
    }

    #[test]
    fn should_map_a_harness_timeout_summary_to_the_timeout_verdict() {
        let outcome = run_wpt_test(
            "a.html",
            &wpt_summary("Timeout", ""),
            Duration::from_secs(5),
        )
        .expect("the run resolves");
        assert_eq!(outcome.verdict, WptVerdict::Timeout);
    }

    #[test]
    fn should_return_a_timeout_verdict_when_the_budget_exhausts() {
        // A page that never renders a verdict: the loop burns the
        // budget and reports Timeout (the operational verdict — the
        // test did not complete).
        let url = Url::parse("http://wpt.test/a.html").expect("the test url parses");
        let url_string = url.to_string();
        let (mock, _captured) = NavMock::new(&[(&url_string, "<html><body></body></html>")]);
        let outcome = run_wpt(&url, Duration::from_millis(150), Navigation::new(mock))
            .expect("the run resolves");
        assert_eq!(outcome.verdict, WptVerdict::Timeout);
        assert!(outcome.summary.is_empty(), "no summary was ever read");
    }

    #[test]
    fn should_fail_the_wpt_run_when_the_page_cannot_fetch() {
        // The fetch failure fails the run (the D36 fail-fast posture —
        // the orchestrator maps a non-zero exit to ERROR).
        let url = Url::parse("http://wpt.test/missing.html").expect("the test url parses");
        let (mock, _captured) = NavMock::new(&[]);
        let err = run_wpt(&url, Duration::from_secs(1), Navigation::new(mock))
            .expect_err("the fetch failure fails the run");
        assert!(
            matches!(err, WindowError::Navigation(_)),
            "the error is the navigation failure: {err:?}"
        );
    }

    #[test]
    fn should_read_a_verdict_the_page_scripts_rendered_before_the_first_tick() {
        // A synchronous summary (rendered during the page-load script
        // pass) reads on the probe's first look — the loop checks the
        // verdict before its first tick.
        let url = Url::parse("http://wpt.test/a.html").expect("the test url parses");
        let url_string = url.to_string();
        let html = format!(
            "<script>var node = document.createElement('div'); \
             node.setAttribute('id', 'summary'); \
             node.textContent = '{}'; \
             document.body.appendChild(node);</script>",
            wpt_summary("OK", "1 Pass")
        );
        let (mock, _captured) = NavMock::new(&[(&url_string, &html)]);
        let outcome =
            run_wpt(&url, Duration::from_secs(5), Navigation::new(mock)).expect("the run resolves");
        assert_eq!(outcome.verdict, WptVerdict::Pass);
    }

    #[test]
    fn should_run_a_wpt_page_whose_harness_rides_an_external_script() {
        // The full WPT shape (the leg-127 probe's chain): the harness
        // script loads via `src` (the D133 G1 fetch step), the inline
        // test script rides after it, and the deferred summary renders
        // through the tick loop — the verdict Pass.
        let url = Url::parse("http://wpt.test/a.html").expect("the test url parses");
        let url_string = url.to_string();
        let page = "<script src='/harness.js'></script><script>/* the test */</script>";
        let harness = wpt_deferred_summary_js(&wpt_summary("OK", "1 Pass"));
        let (mock, _captured) = NavMock::new(&[
            (&url_string, page),
            ("http://wpt.test/harness.js", &harness),
        ]);
        let outcome =
            run_wpt(&url, Duration::from_secs(5), Navigation::new(mock)).expect("the run resolves");
        assert_eq!(
            outcome.verdict,
            WptVerdict::Pass,
            "the external harness script's deferred summary renders the verdict"
        );
    }

    #[test]
    fn should_extract_the_title_from_the_first_title_element_in_document_order() {
        // The title walk (D137): the first `title` element in document
        // order rides (the D107 realm-side shape — the whole tree; the
        // v0 parser synthesizes no head/body, so the walk recurses).
        let document = rowser_dom::parse(
            "<html><head><title>First</title></head><body><title>Second</title></body></html>",
        );
        assert_eq!(document_title(&document).as_deref(), Some("First"));
    }

    #[test]
    fn should_return_no_title_when_the_document_carries_no_title_element() {
        let document = rowser_dom::parse("<html><head></head><body>HI</body></html>");
        assert_eq!(document_title(&document), None);
    }

    #[test]
    fn should_record_a_visit_when_the_presented_page_carries_a_url_and_a_store() {
        // The URL-entry glue pin (D137): the run entry records the
        // initial page's visit — the recording helper takes the store
        // and the base URL the app holds, and the title rides the
        // presented document's first `title` element.
        let url = Url::parse("http://entry.test/page").expect("the url must parse");
        let app = app_over_with_navigation(
            "<html><head><title>Entry</title></head><body>HI</body></html>",
            Some(&url),
            Some(memory_store()),
            BTreeMap::new(),
            None,
            Some(url.clone()),
        );
        let title = document_title(app.page.as_ref().expect("the page must exist").document());
        record_history_visit(
            app.storage.as_ref(),
            app.base_url.as_ref(),
            title.as_deref(),
        );
        let visits = app
            .storage
            .as_ref()
            .expect("the store must be present")
            .visits(10)
            .expect("the listing must land");
        assert_eq!(visits.len(), 1, "the visit must record exactly once");
        assert_eq!(visits[0].url, "http://entry.test/page");
        assert_eq!(visits[0].site, "entry.test");
        assert_eq!(visits[0].title.as_deref(), Some("Entry"));
    }

    #[test]
    fn should_record_no_visit_when_the_url_carries_no_host() {
        // The fail-closed gate (D137, the D56 class): the parser
        // rejects empty hosts, so a URL carrying one is a hand-built
        // shape — the recording site attributes no site and records
        // nothing.
        let storage = memory_store();
        let opaque = Url {
            scheme: "data".to_owned(),
            username: String::new(),
            password: String::new(),
            host: String::new(),
            port: None,
            path: "/ignored".to_owned(),
            query: None,
            fragment: None,
        };
        record_history_visit(Some(&storage), Some(&opaque), Some("T"));
        assert!(
            storage
                .visits(10)
                .expect("the listing must land")
                .is_empty(),
            "the empty-host shape must record nothing"
        );
    }

    #[test]
    fn should_record_no_visit_when_the_store_is_absent() {
        // The D26 posture (D137): the store open already reported — the
        // visit records nowhere and the call returns (the window
        // survives); nothing records, nothing breaks.
        let url = Url::parse("http://entry.test/page").expect("the url must parse");
        record_history_visit(None, Some(&url), Some("T"));
    }

    #[test]
    fn should_record_a_visit_when_a_click_navigation_presents_the_page() {
        // The recording site (D137): the click navigation's converged
        // presentation (apply_navigated_result) records the visit — the
        // URL rides the final URL, the site key is the URL's host (the
        // D136 v0 producer shape), the title rides the presented
        // document's first `title` element, and the wall time is
        // host-driven (the D68 posture).
        let (mock, _captured) = NavMock::new(&[(
            "http://nav.test/b.html",
            "<html><head><title>B Page</title></head><body>BC</body></html>",
        )]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        let before = wall_now_ms();
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        let after = wall_now_ms();
        let visits = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .visits(10)
            .expect("the listing must land");
        assert_eq!(
            visits.len(),
            1,
            "the navigation must record exactly one visit"
        );
        assert_eq!(visits[0].url, "http://nav.test/b.html");
        assert_eq!(visits[0].site, "nav.test");
        assert_eq!(visits[0].title.as_deref(), Some("B Page"));
        assert!(
            visits[0].visited_at_ms >= before && visits[0].visited_at_ms <= after,
            "the visit time must ride the host wall clock ({} outside [{before}, {after}])",
            visits[0].visited_at_ms
        );
    }

    #[test]
    fn should_record_a_visit_when_a_form_submission_navigates() {
        // The recording site (D137): the form submission's converged
        // presentation records the visit — the URL rides the final URL
        // (the query string included — the GET submission shape), and a
        // titleless page records `None` (the visit carried none).
        let (mut app, _captured) = form_app(
            "<body><form action=\"/search\"><input name=\"q\" value=\"ada lovelace\"></form></body>",
            Some("http://form.test/page"),
            &[("http://form.test/search?q=ada+lovelace", "<b>RESULTS</b>")],
        );
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Named(NamedKey::Enter));
        let visits = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .visits(10)
            .expect("the listing must land");
        assert_eq!(
            visits.len(),
            1,
            "the submission must record exactly one visit"
        );
        assert_eq!(visits[0].url, "http://form.test/search?q=ada+lovelace");
        assert_eq!(visits[0].site, "form.test");
        assert_eq!(visits[0].title, None, "a titleless page records no title");
    }

    /// Seeds one visit into the store (the D138 test fixture shape — the
    /// recording contract's fields, the D136 API).
    fn seed_visit(store: &Storage, url: &str, site: &str, title: Option<&str>, visited_at_ms: u64) {
        store
            .record_visit(url, site, title, visited_at_ms)
            .expect("the visit must record");
    }

    // The D39 probe coordinates (measure-before-derive — the scratch
    // probe dump settled them; the probe retired before the commit):
    // the search input's empty-value intrinsic box spans x 20..180 at
    // y 98..114, and the first row's anchor run spans x 37.. at y
    // 143..159 (the forms' parser-assigned ids: search 10, clear 20).
    const PROBE_SEARCH_X: f64 = 30.0;
    const PROBE_SEARCH_Y: f64 = 105.0;
    const PROBE_LINK_X: f64 = 40.0;
    const PROBE_LINK_Y: f64 = 150.0;
    // The leg-133 probe settled the input-probe coordinates (the D39
    // measure-before-derive discipline): the bare `<body><input>` page's
    // empty-value intrinsic box covers the D64 button geometry's point —
    // the input sits at the body's pen (x ~2.. × y 0..16).
    const PROBE_INPUT_X: f64 = 5.0;
    const PROBE_INPUT_Y: f64 = 8.0;

    /// Builds a windowed app presenting the internal history listing page
    /// (D138 — the test shape): the store seeds the listing (injected —
    /// the real profile never rides, the D137 posture), the optional
    /// navigation surface serves the row anchors' clicks, and the
    /// `history_page` marker arms the form intercept. The listing builds
    /// through the same `history_listing_html` + `build_script_surface`
    /// shape the `--history` entry rides.
    fn history_app(store: Storage, navigation: Option<Navigation>) -> WindowApp {
        let listing = history_listing_html(Some(&store), None);
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let page =
            content::build(&listing, SAMPLE_WIDTH, &text).expect("the pipeline must not fail");
        let scroll = ScrollState::new(page.content_height(), SAMPLE_HEIGHT as f32);
        let framebuffer = content::raster(&page, 0.0, SAMPLE_WIDTH, SAMPLE_HEIGHT);
        let mut storage = Some(store);
        let mut session = BTreeMap::new();
        let mut navigation = navigation;
        let (script, bound_origin, cookie_host, realm_signature) = build_script_surface(
            page.document(),
            "the history page",
            None,
            navigation.as_mut(),
            &mut storage,
            &mut session,
        )
        .expect("the script surface builds");
        WindowApp {
            deadline: None,
            failure: None,
            window: None,
            window_id: None,
            renderer: None,
            degraded: false,
            page: Some(page),
            script: Some(script),
            script_epoch: Instant::now(),
            realm_signature: Some(realm_signature),
            navigation,
            base_url: None,
            control: None,
            control_stdio: None,
            control_http: None,
            webdriver: None,
            history_page: true,
            bookmarks_page: false,
            downloads_page: false,
            settings_page: false,
            presented_query: None,
            csp: None,
            csp_report_only: None,
            storage,
            storage_origin: bound_origin,
            session_storage: session,
            cookie_host,
            cookie_path: None,
            cookies_saved_revision: 0,
            downloads_dir: None,
            ws_connector: None,
            ws_sessions: Vec::new(),
            media_host: media::MediaHostState::new(),
            audio_sink: None,
            scroll,
            focus: FocusState::new(),
            form: FormState::new(),
            cursor: None,
            surface: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
            canvas: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
            band_height: 0,
            theme: chrome::Theme::default(),
            tabs: vec![Tab::empty()],
            active_tab: 0,
            omnibox_focused: false,
            omnibox_text: String::new(),
            omnibox_suggestions: Vec::new(),
            omnibox_selected: None,
            context_menu: None,
            crash_probe: None,
            framebuffer,
        }
    }

    #[test]
    fn should_present_the_history_listing_from_the_store() {
        // The listing presentation (D138): the store's visits ride as
        // rows — the label (the title with the URL fallback), the
        // formatted times — newest-first (the store's order, D136).
        let store = memory_store();
        seed_visit(
            &store,
            "https://example.test/a",
            "example.test",
            Some("A page"),
            0,
        );
        seed_visit(&store, "https://example.test/b", "example.test", None, 1000);
        let app = history_app(store, None);
        assert!(app.history_page, "the marker arms the form intercept");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(text.contains("HISTORY"), "the header rides: {text}");
        assert!(
            text.contains("A page"),
            "the titled row's label rides: {text}"
        );
        assert!(
            text.contains("https://example.test/b"),
            "the titleless row's label rides: {text}"
        );
        assert!(
            text.contains("1970-01-01 00:00:00") && text.contains("1970-01-01 00:00:01"),
            "the formatted times ride: {text}"
        );
        let newer = text
            .find("https://example.test/b")
            .expect("the newer row's label rides");
        let older = text.find("A page").expect("the older row's label rides");
        assert!(newer < older, "the newer visit lists first: {text}");
    }

    #[test]
    fn should_present_the_empty_state_when_no_visits_are_recorded() {
        // The empty state (D138): the empty band rides with the forms
        // still reachable (the search/clear stay live on an empty
        // history — the browser shape).
        let app = history_app(memory_store(), None);
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("NO VISITS RECORDED"),
            "the empty band: {text}"
        );
        assert!(text.contains("SEARCH"), "the search form rides: {text}");
        assert!(text.contains("CLEAR ALL"), "the clear form rides: {text}");
    }

    #[test]
    fn should_rerender_the_listing_for_a_typed_search() {
        // The search intercept (D138): typing a query into the search
        // input and pressing Enter re-renders the listing for the query
        // — no fetch rides the form (the page is internal), the
        // non-matching rows drop, and the query bakes into the
        // re-rendered input's value.
        // Geometry (the D39 measure-before-derive discipline — the probe
        // dump settles it): the search input's empty-value box spans the
        // probe coordinates below.
        let store = memory_store();
        seed_visit(
            &store,
            "https://example.test/a",
            "example.test",
            Some("A page"),
            0,
        );
        seed_visit(&store, "https://other.test/b", "other.test", None, 1000);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = history_app(store, Some(Navigation::new(mock)));
        app.cursor = Some(PhysicalPosition::new(PROBE_SEARCH_X, PROBE_SEARCH_Y));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the search input focuses");
        app.apply_key(&Key::Character("other".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            !text.contains("A page"),
            "the non-matching row drops: {text}"
        );
        assert!(
            text.contains("https://other.test/b"),
            "the matching row rides: {text}"
        );
        let input = find_element(page.document(), "input").expect("the search input rides");
        assert_eq!(
            input.attribute("value"),
            Some("other"),
            "the query bakes into the re-rendered input"
        );
    }

    #[test]
    fn should_clear_the_history_on_the_clear_action() {
        // The clear intercept (D138): the clear form's action token
        // clears the store and re-renders the empty listing — no fetch
        // rides the form. The clear branch reads no form data, so the
        // hand-built facts need no parser-assigned form id (the action
        // token decides — the D138 shape).
        let store = memory_store();
        seed_visit(&store, "https://example.test/a", "example.test", None, 0);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = history_app(store, Some(Navigation::new(mock)));
        app.submit_history_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(CLEAR_FORM_ACTION.to_owned()),
            method: None,
        });
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let visits = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .visits(10)
            .expect("the listing must land");
        assert!(visits.is_empty(), "the store cleared");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("NO VISITS RECORDED"),
            "the empty state re-renders: {text}"
        );
    }

    #[test]
    fn should_preserve_the_query_across_the_history_clear() {
        // The query preservation (D145): the clear re-render carries the
        // presented query — the search context survives the clear (the
        // D138 clear re-render's refinement: the presented query rides
        // the re-render instead of dropping to the plain listing).
        let store = memory_store();
        seed_visit(&store, "https://example.test/a", "example.test", None, 0);
        seed_visit(&store, "https://other.test/b", "other.test", None, 1000);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = history_app(store, Some(Navigation::new(mock)));
        // The typed search (the D138 geometry) — the query bakes into
        // the re-rendered input.
        app.cursor = Some(PhysicalPosition::new(PROBE_SEARCH_X, PROBE_SEARCH_Y));
        app.apply_click();
        app.apply_key(&Key::Character("test".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        let baked = app
            .page
            .as_ref()
            .and_then(|page| find_element(page.document(), "input"))
            .and_then(|input| input.attribute("value"))
            .map(str::to_owned);
        assert_eq!(
            baked.as_deref(),
            Some("test"),
            "the query bakes into the search re-render"
        );
        // The clear action (the hand-built facts — the action token
        // decides, the D138 shape).
        app.submit_history_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(CLEAR_FORM_ACTION.to_owned()),
            method: None,
        });
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let visits = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .visits(10)
            .expect("the listing must land");
        assert!(visits.is_empty(), "the store cleared");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("NO VISITS RECORDED"),
            "the empty state re-renders: {text}"
        );
        let input = find_element(page.document(), "input").expect("the search input rides");
        assert_eq!(
            input.attribute("value"),
            Some("test"),
            "the query survives the clear re-render"
        );
    }

    #[test]
    fn should_reset_the_presented_query_on_a_navigation() {
        // The navigation reset (D145): the presented query never
        // outlives the page the listing built from — the navigation
        // replaces the internal listing (the D138 marker-reset posture
        // extends to the query). The row anchor rides the search
        // re-render (the identical band structure — the D39 geometry).
        let store = memory_store();
        seed_visit(&store, "https://example.test/a", "example.test", None, 0);
        seed_visit(&store, "https://other.test/b", "other.test", None, 1000);
        let (mock, captured) = NavMock::new(&[("https://other.test/b", "<b>ABC</b>")]);
        let mut app = history_app(store, Some(Navigation::new(mock)));
        // The typed search — the query rides the presented state.
        app.cursor = Some(PhysicalPosition::new(PROBE_SEARCH_X, PROBE_SEARCH_Y));
        app.apply_click();
        app.apply_key(&Key::Character("test".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert_eq!(
            app.presented_query.as_deref(),
            Some("test"),
            "the search rides the presented query"
        );
        // The first row (newest-first: b) navigates.
        app.cursor = Some(PhysicalPosition::new(PROBE_LINK_X, PROBE_LINK_Y));
        app.apply_click();
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the row anchor navigated");
        assert_eq!(requests[0].0, "https://other.test/b");
        assert!(
            !app.history_page,
            "the navigation resets the listing marker"
        );
        assert_eq!(
            app.presented_query, None,
            "the navigation resets the presented query"
        );
        let page = app.page.expect("the presented page must exist");
        assert_eq!(
            document_text(page.document()),
            "ABC",
            "the fetched page presents"
        );
    }

    #[test]
    fn should_navigate_to_a_history_row_link() {
        // The row anchor's click (D138 over the D68 wiring): the link
        // navigates through the navigation surface, the windowed state
        // rebuilds over the fetched page, the listing marker resets (the
        // form intercept never rides a document-source page), and the
        // navigation records the visit (the D137 convergence rides — the
        // injected store keeps the real profile out).
        // Geometry (the D39 measure-before-derive discipline — the probe
        // dump settles it): the first row's anchor run spans the probe
        // coordinates below.
        let store = memory_store();
        seed_visit(&store, "https://example.test/a", "example.test", None, 0);
        let (mock, captured) = NavMock::new(&[("https://example.test/a", "<b>ABC</b>")]);
        let mut app = history_app(store, Some(Navigation::new(mock)));
        app.cursor = Some(PhysicalPosition::new(PROBE_LINK_X, PROBE_LINK_Y));
        app.apply_click();
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the row anchor navigated");
        assert_eq!(requests[0].0, "https://example.test/a");
        assert!(
            !app.history_page,
            "the navigation resets the listing marker"
        );
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string).as_deref(),
            Some("https://example.test/a"),
            "the base URL tracks the navigated page"
        );
        let page = app.page.expect("the presented page must exist");
        assert_eq!(
            document_text(page.document()),
            "ABC",
            "the fetched page presents"
        );
        let visits = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .visits(10)
            .expect("the listing must land");
        assert_eq!(visits.len(), 2, "the seed visit + the navigated visit");
        assert_eq!(visits[0].url, "https://example.test/a", "newest-first");
        assert_eq!(visits[0].site, "example.test");
        assert_eq!(visits[0].title, None, "a titleless page records no title");
        assert!(
            visits[0].visited_at_ms > visits[1].visited_at_ms,
            "the navigated visit (host wall time) is newest"
        );
    }

    // --- Bookmark consumer wiring (leg 133, D140) -------------------------------
    //
    // The D139 bookmark store's consumers: the windowed bookmark listing
    // (the `--bookmarks` entry's page — the D138 history-listing shape)
    // and the add affordance (the `b` key bookmarks the presented page —
    // the star-button analog in the chrome-less v0).

    /// Seeds one bookmark into the store (the D140 test fixture shape —
    /// the D139 API).
    fn seed_bookmark(store: &Storage, url: &str, title: Option<&str>, created_at_ms: u64) {
        store
            .add_bookmark(url, title, created_at_ms)
            .expect("the bookmark must add");
    }

    /// Builds a windowed app presenting the internal bookmark listing page
    /// (D140 — the test shape): the store seeds the listing (injected —
    /// the real profile never rides, the D137 posture), the optional
    /// navigation surface serves the row anchors' clicks, and the
    /// `bookmarks_page` marker arms the form intercept. The listing builds
    /// through the same `bookmark_listing_html` + `build_script_surface`
    /// shape the `--bookmarks` entry rides.
    fn bookmarks_app(store: Storage, navigation: Option<Navigation>) -> WindowApp {
        let listing = bookmark_listing_html(Some(&store), None);
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let page =
            content::build(&listing, SAMPLE_WIDTH, &text).expect("the pipeline must not fail");
        let scroll = ScrollState::new(page.content_height(), SAMPLE_HEIGHT as f32);
        let framebuffer = content::raster(&page, 0.0, SAMPLE_WIDTH, SAMPLE_HEIGHT);
        let mut storage = Some(store);
        let mut session = BTreeMap::new();
        let mut navigation = navigation;
        let (script, bound_origin, cookie_host, realm_signature) = build_script_surface(
            page.document(),
            "the bookmarks page",
            None,
            navigation.as_mut(),
            &mut storage,
            &mut session,
        )
        .expect("the script surface builds");
        WindowApp {
            deadline: None,
            failure: None,
            window: None,
            window_id: None,
            renderer: None,
            degraded: false,
            page: Some(page),
            script: Some(script),
            script_epoch: Instant::now(),
            realm_signature: Some(realm_signature),
            navigation,
            base_url: None,
            control: None,
            control_stdio: None,
            control_http: None,
            webdriver: None,
            history_page: false,
            bookmarks_page: true,
            downloads_page: false,
            settings_page: false,
            presented_query: None,
            csp: None,
            csp_report_only: None,
            storage,
            storage_origin: bound_origin,
            session_storage: session,
            cookie_host,
            cookie_path: None,
            cookies_saved_revision: 0,
            downloads_dir: None,
            ws_connector: None,
            ws_sessions: Vec::new(),
            media_host: media::MediaHostState::new(),
            audio_sink: None,
            scroll,
            focus: FocusState::new(),
            form: FormState::new(),
            cursor: None,
            surface: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
            canvas: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
            band_height: 0,
            theme: chrome::Theme::default(),
            tabs: vec![Tab::empty()],
            active_tab: 0,
            omnibox_focused: false,
            omnibox_text: String::new(),
            omnibox_suggestions: Vec::new(),
            omnibox_selected: None,
            context_menu: None,
            crash_probe: None,
            framebuffer,
        }
    }

    #[test]
    fn should_present_the_bookmarks_listing_from_the_store() {
        // The listing presentation (D140): the store's bookmarks ride as
        // rows — the label (the title with the URL fallback), the
        // formatted times — newest-first (the store's order, D139).
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", Some("A page"), 0);
        seed_bookmark(&store, "https://example.test/b", None, 1000);
        let app = bookmarks_app(store, None);
        assert!(app.bookmarks_page, "the marker arms the form intercept");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(text.contains("BOOKMARKS"), "the header rides: {text}");
        assert!(
            text.contains("A page"),
            "the titled row's label rides: {text}"
        );
        assert!(
            text.contains("https://example.test/b"),
            "the titleless row's label rides: {text}"
        );
        assert!(
            text.contains("1970-01-01 00:00:00") && text.contains("1970-01-01 00:00:01"),
            "the formatted times ride: {text}"
        );
        let newer = text
            .find("https://example.test/b")
            .expect("the newer row's label rides");
        let older = text.find("A page").expect("the older row's label rides");
        assert!(newer < older, "the newer bookmark lists first: {text}");
    }

    #[test]
    fn should_present_the_empty_state_when_no_bookmarks_are_saved() {
        // The empty state (D140 + the D147 clear form): the empty band
        // rides with the search form still reachable (the D138 shape —
        // the search stays reachable on an empty bookmark listing) and
        // the clear-all form rides the empty state alike (the D146
        // download-clear sibling shape — the form rides both states).
        let app = bookmarks_app(memory_store(), None);
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("NO BOOKMARKS SAVED"),
            "the empty band: {text}"
        );
        assert!(text.contains("SEARCH"), "the search form rides: {text}");
        assert!(
            text.contains("CLEAR ALL"),
            "the clear-all form rides the empty listing: {text}"
        );
    }

    #[test]
    fn should_rerender_the_listing_for_a_typed_bookmark_search() {
        // The search intercept (D140): typing a query into the search
        // input and pressing Enter re-renders the listing for the query
        // — no fetch rides the form (the page is internal), the
        // non-matching rows drop, and the query bakes into the
        // re-rendered input's value (the D138 shape).
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", Some("A page"), 0);
        seed_bookmark(&store, "https://other.test/b", None, 1000);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        app.cursor = Some(PhysicalPosition::new(PROBE_SEARCH_X, PROBE_SEARCH_Y));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the search input focuses");
        app.apply_key(&Key::Character("other".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            !text.contains("A page"),
            "the non-matching row drops: {text}"
        );
        assert!(
            text.contains("https://other.test/b"),
            "the matching row rides: {text}"
        );
        let input = find_element(page.document(), "input").expect("the search input rides");
        assert_eq!(
            input.attribute("value"),
            Some("other"),
            "the query bakes into the re-rendered input"
        );
    }

    #[test]
    fn should_navigate_to_a_bookmark_row_link() {
        // The row anchor's click (D140 over the D68 wiring): the link
        // navigates through the navigation surface, the windowed state
        // rebuilds over the fetched page, the listing marker resets (the
        // form intercept never rides a document-source page), and the
        // navigation records the visit (the D137 convergence rides — the
        // injected store keeps the real profile out).
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", Some("A page"), 0);
        let (mock, captured) = NavMock::new(&[("https://example.test/a", "<b>ABC</b>")]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        app.cursor = Some(PhysicalPosition::new(PROBE_LINK_X, PROBE_LINK_Y));
        app.apply_click();
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the row anchor navigated");
        assert_eq!(requests[0].0, "https://example.test/a");
        assert!(
            !app.bookmarks_page,
            "the navigation resets the listing marker"
        );
        let page = app.page.expect("the presented page must exist");
        assert_eq!(
            document_text(page.document()),
            "ABC",
            "the fetched page presents"
        );
        let visits = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .visits(10)
            .expect("the listing must land");
        assert_eq!(
            visits.len(),
            1,
            "the navigation records its visit (the seeded bookmark rides \
             the bookmarks table — the D139 concern isolation)"
        );
        assert_eq!(
            visits[0].url, "https://example.test/a",
            "the navigated visit"
        );
    }

    #[test]
    fn should_bookmark_the_presented_page_when_b_is_pressed() {
        // The add affordance (D140): `b` bookmarks the presented page —
        // the base URL + the document's title ride the D139 store's
        // `add_bookmark` (the host-driven wall time — the D68 posture).
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = app_navigating(
            "<html><head><title>The Page</title></head><body>HI</body></html>",
            mock,
            Some(Url::parse("https://example.test/page").expect("the url must parse")),
        );
        app.apply_key(&Key::Character("b".into()));
        let bookmarks = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .bookmarks(10)
            .expect("the listing must land");
        assert_eq!(bookmarks.len(), 1, "the bookmark must record exactly once");
        assert_eq!(bookmarks[0].url, "https://example.test/page");
        assert_eq!(bookmarks[0].title.as_deref(), Some("The Page"));
        assert!(bookmarks[0].created_at_ms > 0, "the host wall time rides");
    }

    #[test]
    fn should_not_bookmark_when_the_page_carries_no_url() {
        // The fail-open gate (D140 — the D137 recording-site sibling):
        // the file/default/internal entries carry no URL to bookmark —
        // the add records nothing and the window survives.
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = app_navigating("<body>HI</body>", mock, None);
        app.apply_key(&Key::Character("b".into()));
        assert!(
            app.storage
                .as_ref()
                .expect("the injected store must be present")
                .bookmarks(10)
                .expect("the listing must land")
                .is_empty(),
            "the URL-less page records no bookmark"
        );
    }

    #[test]
    fn should_not_bookmark_while_a_text_input_is_focused() {
        // The branch ordering (D140): a focused text-editable captures
        // the key (form editing — the leg 24/63 posture) before the
        // bookmark key reads, so `b` types into the input instead of
        // bookmarking the page.
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = app_navigating(
            "<html><head><title>The Page</title></head><body><input></body></html>",
            mock,
            Some(Url::parse("https://example.test/page").expect("the url must parse")),
        );
        app.cursor = Some(PhysicalPosition::new(PROBE_INPUT_X, PROBE_INPUT_Y));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the input focuses");
        app.apply_key(&Key::Character("b".into()));
        assert!(
            app.storage
                .as_ref()
                .expect("the injected store must be present")
                .bookmarks(10)
                .expect("the listing must land")
                .is_empty(),
            "the editing key never bookmarks"
        );
        assert!(app.focus.focused().is_some(), "the focus survives the edit");
    }

    #[test]
    fn should_remove_the_bookmark_on_the_delete_action() {
        // The delete intercept (D141): the row delete form's action
        // token carries the bookmark's ULID id after the
        // [`BOOKMARK_DELETE_FORM_ACTION`] prefix (the hidden input does
        // not submit — the D71 v0 limit — so the id rides the action
        // itself). The intercept removes the row by id and re-renders
        // the listing — no fetch rides the form.
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", Some("A page"), 0);
        seed_bookmark(&store, "https://example.test/b", None, 0);
        let seeded = store.bookmarks(10).expect("the seed must land").clone();
        assert_eq!(seeded.len(), 2, "both bookmarks seed");
        // The newest-first order (D139): the first row is `b`.
        let drop_id = seeded[0].id.clone();
        let (mock, captured) = NavMock::new(&[]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        app.submit_bookmarks_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{BOOKMARK_DELETE_FORM_ACTION}:{drop_id}")),
            method: None,
        });
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let remaining = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .bookmarks(10)
            .expect("the listing must land");
        assert_eq!(remaining.len(), 1, "the removed row is gone");
        assert_eq!(
            remaining[0].url, "https://example.test/a",
            "the survivor rides"
        );
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("https://example.test/a"),
            "the re-rendered listing carries the survivor: {text}"
        );
        assert!(
            !text.contains("https://example.test/b"),
            "the re-rendered listing drops the removed row: {text}"
        );
    }

    #[test]
    fn should_survive_a_delete_action_that_carries_no_id() {
        // The empty-id guard (D141): the delete action
        // `rowser-bookmarks:delete:` carries no id after the colon —
        // the intercept reports and the page survives (the D26 posture:
        // no store call, no re-render).
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", None, 0);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        app.submit_bookmarks_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{BOOKMARK_DELETE_FORM_ACTION}:")),
            method: None,
        });
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let bookmarks = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .bookmarks(10)
            .expect("the listing must land");
        assert_eq!(bookmarks.len(), 1, "the store stays untouched");
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(
            text.contains("https://example.test/a"),
            "the presented listing survives: {text}"
        );
    }

    #[test]
    fn should_preserve_the_query_across_a_bookmark_delete() {
        // The query preservation (D145 — the D141 delete re-render's
        // refinement): the delete re-render carries the presented query
        // — the user keeps the search context across row deletions (the
        // survivor re-filters under the preserved query).
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", Some("A page"), 0);
        seed_bookmark(&store, "https://other.test/b", None, 1000);
        let seeded = store.bookmarks(10).expect("the seed must land").clone();
        assert_eq!(seeded.len(), 2, "both bookmarks seed");
        // The newest-first order (D139): the first row is `b`.
        let drop_id = seeded[0].id.clone();
        let (mock, captured) = NavMock::new(&[]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        // The typed search — both rows match "test".
        app.cursor = Some(PhysicalPosition::new(PROBE_SEARCH_X, PROBE_SEARCH_Y));
        app.apply_click();
        app.apply_key(&Key::Character("test".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        // The delete action (the hand-built facts — the D141 shape).
        app.submit_bookmarks_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{BOOKMARK_DELETE_FORM_ACTION}:{drop_id}")),
            method: None,
        });
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let remaining = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .bookmarks(10)
            .expect("the listing must land");
        assert_eq!(remaining.len(), 1, "the removed row is gone");
        assert_eq!(
            remaining[0].url, "https://example.test/a",
            "the survivor rides"
        );
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("https://example.test/a"),
            "the re-rendered listing carries the survivor: {text}"
        );
        assert!(
            !text.contains("https://other.test/b"),
            "the re-rendered listing drops the removed row: {text}"
        );
        let input = find_element(page.document(), "input").expect("the search input rides");
        assert_eq!(
            input.attribute("value"),
            Some("test"),
            "the query survives the delete re-render"
        );
    }

    #[test]
    fn should_clear_the_bookmarks_on_the_clear_action() {
        // The clear intercept (D147 — the D138 history-clear / D146
        // download-clear sibling shape): the clear form's action token
        // clears the store and re-renders the empty listing — the
        // hand-built facts need no parser-assigned form id (the action
        // token decides, the D138 shape).
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", Some("A page"), 0);
        seed_bookmark(&store, "https://other.test/b", None, 1000);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        app.submit_bookmarks_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(BOOKMARK_CLEAR_FORM_ACTION.to_owned()),
            method: None,
        });
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let bookmarks = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .bookmarks(10)
            .expect("the listing must land");
        assert!(bookmarks.is_empty(), "the store cleared");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("NO BOOKMARKS SAVED"),
            "the empty state re-renders: {text}"
        );
    }

    #[test]
    fn should_preserve_the_query_across_the_bookmark_clear() {
        // The query preservation (D145 over the D147 clear arm): the
        // clear re-render carries the presented query — the search
        // context survives the clear (the empty state + the query
        // baked into the search input).
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", Some("A page"), 0);
        seed_bookmark(&store, "https://other.test/b", None, 1000);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        // The typed search — both rows match "test".
        app.cursor = Some(PhysicalPosition::new(PROBE_SEARCH_X, PROBE_SEARCH_Y));
        app.apply_click();
        app.apply_key(&Key::Character("test".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        // The clear action (the hand-built facts — the D147 shape).
        app.submit_bookmarks_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(BOOKMARK_CLEAR_FORM_ACTION.to_owned()),
            method: None,
        });
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let bookmarks = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .bookmarks(10)
            .expect("the listing must land");
        assert!(bookmarks.is_empty(), "the store cleared");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("NO BOOKMARKS SAVED"),
            "the empty state re-renders: {text}"
        );
        let input = find_element(page.document(), "input").expect("the search input rides");
        assert_eq!(
            input.attribute("value"),
            Some("test"),
            "the query survives the clear re-render"
        );
    }

    /// The laid-out tree's first edit-form title control's run path + its
    /// enclosing form's submission facts (the leg-140 test shape — the
    /// D148 edit surface): the edit arm collects the form data at
    /// `form_index`, so the hand-built facts resolve the parser-assigned
    /// id from the presented tree instead of guessing it (the D141
    /// hand-built shape extends — the edit form's controls ride the
    /// row's edit form; the D60 element id is the form's index).
    fn edit_form_controls(page: &Page) -> (RunPath, rowser_layout::FormFacts) {
        fn walk(
            laid: &rowser_layout::LaidBox,
            prefix: &mut Vec<usize>,
        ) -> Option<(RunPath, rowser_layout::FormFacts)> {
            for (index, child) in laid.children.iter().enumerate() {
                match child {
                    rowser_layout::LaidChild::Block(block) => {
                        prefix.push(index);
                        if let Some(found) = walk(block, prefix) {
                            return Some(found);
                        }
                        prefix.pop();
                    }
                    rowser_layout::LaidChild::Inline(inline) => {
                        for (segment, segment_laid) in inline.segments.iter().enumerate() {
                            for (run_index, run) in segment_laid.runs.iter().enumerate() {
                                prefix.push(index);
                                prefix.push(segment);
                                prefix.push(run_index);
                                if let Some(facts) = run
                                    .identity
                                    .as_ref()
                                    .filter(|identity| {
                                        identity.name.as_deref() == Some(BOOKMARK_EDIT_TITLE_FIELD)
                                    })
                                    .and_then(|identity| identity.form.clone())
                                {
                                    return Some((prefix.clone(), facts));
                                }
                                prefix.pop();
                                prefix.pop();
                                prefix.pop();
                            }
                        }
                    }
                }
            }
            None
        }
        walk(&page.result().root, &mut Vec::new())
            .expect("the listing carries an edit form's title control")
    }

    #[test]
    fn should_update_the_bookmark_on_the_edit_action() {
        // The edit intercept (D148 — the D141 delete sibling shape):
        // the row edit form's action token carries the bookmark's ULID
        // id; the title edit rides the live form state (the D71
        // collection shape — the overlay seeds at the run text's end),
        // the store updates url + title (the creation time untouched),
        // and the re-rendered listing carries the new label.
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", Some("A page"), 0);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        let (title_path, facts) =
            edit_form_controls(app.page.as_ref().expect("the presented page must exist"));
        assert!(
            app.form
                .apply_key(&title_path, "A page", &FormKey::Character("edited".into())),
            "the title edit lands in the form state"
        );
        app.submit_bookmarks_form(&facts);
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let bookmarks = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .bookmarks(10)
            .expect("the listing must land");
        assert_eq!(bookmarks.len(), 1, "the edit adds no row");
        assert_eq!(
            bookmarks[0].url, "https://example.test/a",
            "the url rides unchanged"
        );
        assert_eq!(
            bookmarks[0].title.as_deref(),
            Some("A pageedited"),
            "the edited title lands"
        );
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("A pageedited"),
            "the re-rendered listing carries the new label: {text}"
        );
    }

    #[test]
    fn should_not_write_an_empty_url_on_the_edit_action() {
        // The producer-layer validation (D148 — the D139 posture: the
        // store stays thin, the producer owns validation): the edit
        // form's url input carries the empty url — the intercept
        // reports and survives (the D26 posture), the store was not
        // written (the title overlay would have landed without the
        // gate).
        let store = memory_store();
        seed_bookmark(&store, "", Some("T"), 0);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        let (title_path, facts) =
            edit_form_controls(app.page.as_ref().expect("the presented page must exist"));
        assert!(
            app.form
                .apply_key(&title_path, "T", &FormKey::Character("2".into())),
            "the title edit lands in the form state"
        );
        app.submit_bookmarks_form(&facts);
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let bookmarks = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .bookmarks(10)
            .expect("the listing must land");
        assert_eq!(bookmarks.len(), 1, "the gated edit adds no row");
        assert_eq!(bookmarks[0].url, "", "the empty url stays");
        assert_eq!(
            bookmarks[0].title.as_deref(),
            Some("T"),
            "the gated edit wrote nothing"
        );
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(
            text.contains("BOOKMARKS"),
            "the presented listing survives: {text}"
        );
    }

    #[test]
    fn should_normalize_the_empty_title_on_the_edit_action() {
        // The title gate (D148): the titleless bookmark's edit form
        // carries the empty title input — the submitted empty title
        // rides as `None` (the row label falls back to the url — the
        // D140 shape; a stored empty title would render an empty
        // label). The url rides unchanged (the seed value).
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", None, 0);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        let (_title_path, facts) =
            edit_form_controls(app.page.as_ref().expect("the presented page must exist"));
        app.submit_bookmarks_form(&facts);
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let bookmarks = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .bookmarks(10)
            .expect("the listing must land");
        assert_eq!(bookmarks.len(), 1, "the edit adds no row");
        assert_eq!(
            bookmarks[0].url, "https://example.test/a",
            "the url rides unchanged"
        );
        assert_eq!(
            bookmarks[0].title, None,
            "the empty title rides as None (not Some(\"\"))"
        );
    }

    #[test]
    fn should_survive_an_edit_action_that_carries_no_id() {
        // The empty-id guard (D148 — the D141 delete sibling shape):
        // the edit action `rowser-bookmarks:edit:` carries no id after
        // the colon — the intercept reports and the page survives (the
        // D26 posture: no store call, no re-render).
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", None, 0);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        app.submit_bookmarks_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{BOOKMARK_EDIT_FORM_ACTION}:")),
            method: None,
        });
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let bookmarks = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .bookmarks(10)
            .expect("the listing must land");
        assert_eq!(bookmarks.len(), 1, "the store stays untouched");
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(
            text.contains("https://example.test/a"),
            "the presented listing survives: {text}"
        );
    }

    #[test]
    fn should_preserve_the_query_across_an_edit_re_render() {
        // The query preservation (D145 over the D148 edit arm): the
        // edit re-render carries the presented query — the search
        // context survives the row edit (the uniform rule: every
        // page-originated re-render preserves the query; only
        // navigation resets it).
        let store = memory_store();
        seed_bookmark(&store, "https://example.test/a", Some("A page"), 0);
        seed_bookmark(&store, "https://other.test/b", None, 1000);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = bookmarks_app(store, Some(Navigation::new(mock)));
        // The typed search — both rows match "test".
        app.cursor = Some(PhysicalPosition::new(PROBE_SEARCH_X, PROBE_SEARCH_Y));
        app.apply_click();
        app.apply_key(&Key::Character("test".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        // The edit — the newest row (b, titleless) rides the first
        // edit form; the overlay seeds the empty title input.
        let (title_path, facts) =
            edit_form_controls(app.page.as_ref().expect("the presented page must exist"));
        assert!(
            app.form
                .apply_key(&title_path, "", &FormKey::Character("B page".into())),
            "the title edit lands in the form state"
        );
        app.submit_bookmarks_form(&facts);
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(text.contains("B page"), "the edited row rides: {text}");
        assert!(text.contains("A page"), "the other row rides: {text}");
        let input = find_element(page.document(), "input").expect("the search input rides");
        assert_eq!(
            input.attribute("value"),
            Some("test"),
            "the query survives the edit re-render"
        );
    }

    // --- Download shelf UI (leg 136, D143 + leg 137, D144) -------------------
    //
    // The display-side consumer of the D142 download store: the windowed
    // download shelf listing (the `--downloads` entry's page — the
    // D138/D140 listing shape's sibling). The shelf carries the search
    // form + the per-row delete forms (the D138/D140/D141 sibling shapes)
    // and no row anchors (the open affordance rides the download
    // manager's leg).

    /// Seeds one download into the store and returns its ULID id (the
    /// leg-136 test fixture shape — the D142 API).
    fn seed_download(store: &Storage, url: &str, filename: &str, created_at_ms: u64) -> String {
        store
            .add_download(url, filename, created_at_ms)
            .expect("the download must add")
    }

    /// Builds a windowed app presenting the internal download shelf page
    /// (leg 136 — the test shape): the store seeds the shelf (injected —
    /// the real profile never rides, the D137 posture), and the
    /// `downloads_page` marker arms the form intercept. The shelf builds
    /// through the same `download_listing_html` + `build_script_surface`
    /// shape the `--downloads` entry rides. The shelf carries row
    /// anchors (the D153 source-url navigation); the optional
    /// navigation surface serves the row anchors' clicks + the retry
    /// arm's client (the pins that never click a row anchor nor drive a
    /// transfer pass `None`).
    fn downloads_app(store: Storage, navigation: Option<Navigation>) -> WindowApp {
        let listing = download_listing_html(Some(&store), None);
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let page =
            content::build(&listing, SAMPLE_WIDTH, &text).expect("the pipeline must not fail");
        let scroll = ScrollState::new(page.content_height(), SAMPLE_HEIGHT as f32);
        let framebuffer = content::raster(&page, 0.0, SAMPLE_WIDTH, SAMPLE_HEIGHT);
        let mut storage = Some(store);
        let mut session = BTreeMap::new();
        let mut navigation = navigation;
        let (script, bound_origin, cookie_host, realm_signature) = build_script_surface(
            page.document(),
            "the downloads page",
            None,
            navigation.as_mut(),
            &mut storage,
            &mut session,
        )
        .expect("the script surface builds");
        WindowApp {
            deadline: None,
            failure: None,
            window: None,
            window_id: None,
            renderer: None,
            degraded: false,
            page: Some(page),
            script: Some(script),
            script_epoch: Instant::now(),
            realm_signature: Some(realm_signature),
            navigation,
            base_url: None,
            control: None,
            control_stdio: None,
            control_http: None,
            webdriver: None,
            history_page: false,
            bookmarks_page: false,
            downloads_page: true,
            settings_page: false,
            presented_query: None,
            csp: None,
            csp_report_only: None,
            storage,
            storage_origin: bound_origin,
            session_storage: session,
            cookie_host,
            cookie_path: None,
            cookies_saved_revision: 0,
            downloads_dir: None,
            ws_connector: None,
            ws_sessions: Vec::new(),
            media_host: media::MediaHostState::new(),
            audio_sink: None,
            scroll,
            focus: FocusState::new(),
            form: FormState::new(),
            cursor: None,
            surface: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
            canvas: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
            band_height: 0,
            theme: chrome::Theme::default(),
            tabs: vec![Tab::empty()],
            active_tab: 0,
            omnibox_focused: false,
            omnibox_text: String::new(),
            omnibox_suggestions: Vec::new(),
            omnibox_selected: None,
            context_menu: None,
            crash_probe: None,
            framebuffer,
        }
    }

    #[test]
    fn should_present_the_downloads_listing_from_the_store() {
        // The listing presentation (D143 — the D149 progress shape
        // rides): the store's downloads ride as rows — the filename,
        // the state label, the progress text (the human-readable units
        // + the percentage), the source url, the creation time — and
        // the terminal row rides the completed-time line (the D149
        // shape) — newest-first (the store's order, D142).
        let store = memory_store();
        let completed = store
            .add_download("https://example.test/a", "a.bin", 0)
            .expect("the download adds");
        store
            .update_download(
                &completed,
                DownloadState::Completed,
                1024,
                Some(1024),
                Some(2000),
            )
            .expect("the terminal write lands");
        seed_download(&store, "https://example.test/b", "b.bin", 1000);
        let app = downloads_app(store, None);
        assert!(app.downloads_page, "the marker arms the form intercept");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(text.contains("DOWNLOADS"), "the header rides: {text}");
        assert!(
            text.contains("a.bin"),
            "the older row's filename rides: {text}"
        );
        assert!(
            text.contains("b.bin"),
            "the newer row's filename rides: {text}"
        );
        assert!(
            text.contains("COMPLETED") && text.contains("INITIATED"),
            "the state labels ride: {text}"
        );
        assert!(
            text.contains("1.0 KB / 1.0 KB (100%)") && text.contains("0 B"),
            "the progress texts ride: {text}"
        );
        assert!(
            text.contains("1970-01-01 00:00:02"),
            "the completed-time line rides the terminal row: {text}"
        );
        assert!(
            text.contains("https://example.test/a") && text.contains("https://example.test/b"),
            "the source urls ride: {text}"
        );
        let newer = text.find("b.bin").expect("the newer row's filename rides");
        let older = text.find("a.bin").expect("the older row's filename rides");
        assert!(newer < older, "the newer download lists first: {text}");
    }

    #[test]
    fn should_present_the_empty_state_when_no_downloads_exist() {
        // The empty state (D144): the empty band rides with the search
        // form still reachable (the D138/D140 shape — the search stays
        // reachable on an empty shelf); no delete form rides (the D141
        // lesson: the assertion rides the button absence).
        let app = downloads_app(memory_store(), None);
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(text.contains("NO DOWNLOADS"), "the empty band: {text}");
        assert!(!text.contains("INITIATED"), "no download rows ride: {text}");
        assert!(text.contains("SEARCH"), "the search form rides: {text}");
        assert!(
            !text.contains("REMOVE"),
            "no delete button rides the empty listing: {text}"
        );
    }

    #[test]
    fn should_rerender_the_listing_for_a_typed_download_search() {
        // The search intercept (D144 — the D140 sibling shape): typing a
        // query into the search input and pressing Enter re-renders the
        // listing for the query — no fetch rides the form (the page is
        // internal — the intercept precedes the navigation check, and
        // the helper carries no navigation surface at all), the
        // non-matching rows drop, and the query bakes into the
        // re-rendered input's value (the D138 shape).
        let store = memory_store();
        seed_download(&store, "https://example.test/a", "a.bin", 0);
        seed_download(&store, "https://other.test/b", "b.bin", 1000);
        let mut app = downloads_app(store, None);
        app.cursor = Some(PhysicalPosition::new(PROBE_SEARCH_X, PROBE_SEARCH_Y));
        app.apply_click();
        assert!(app.focus.focused().is_some(), "the search input focuses");
        app.apply_key(&Key::Character("other".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            !text.contains("a.bin"),
            "the non-matching row drops: {text}"
        );
        assert!(text.contains("b.bin"), "the matching row rides: {text}");
        let input = find_element(page.document(), "input").expect("the search input rides");
        assert_eq!(
            input.attribute("value"),
            Some("other"),
            "the query bakes into the re-rendered input"
        );
    }

    #[test]
    fn should_remove_the_download_on_the_delete_action() {
        // The delete intercept (D144 — the D141 sibling shape): the row
        // delete form's action token carries the download's ULID id
        // after the [`DOWNLOAD_DELETE_FORM_ACTION`] prefix (the hidden
        // input does not submit — the D71 v0 limit — so the id rides the
        // action itself). The intercept removes the row by id and
        // re-renders the listing.
        let store = memory_store();
        seed_download(&store, "https://example.test/a", "a.bin", 0);
        seed_download(&store, "https://example.test/b", "b.bin", 0);
        let seeded = store.downloads(10).expect("the seed must land").clone();
        assert_eq!(seeded.len(), 2, "both downloads seed");
        // The newest-first order (D142): the first row is `b`.
        let drop_id = seeded[0].id.clone();
        let mut app = downloads_app(store, None);
        app.submit_downloads_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{DOWNLOAD_DELETE_FORM_ACTION}:{drop_id}")),
            method: None,
        });
        let remaining = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .downloads(10)
            .expect("the listing must land");
        assert_eq!(remaining.len(), 1, "the removed row is gone");
        assert_eq!(
            remaining[0].url, "https://example.test/a",
            "the survivor rides"
        );
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("a.bin"),
            "the re-rendered listing carries the survivor: {text}"
        );
        assert!(
            !text.contains("b.bin"),
            "the re-rendered listing drops the removed row: {text}"
        );
    }

    #[test]
    fn should_survive_a_download_delete_action_with_no_id() {
        // The empty-id guard (D144 — the D141 sibling): the delete
        // action `rowser-downloads:delete:` carries no id after the
        // colon — the intercept reports and the page survives (the D26
        // posture: no store call, no re-render).
        let store = memory_store();
        seed_download(&store, "https://example.test/a", "a.bin", 0);
        let mut app = downloads_app(store, None);
        app.submit_downloads_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{DOWNLOAD_DELETE_FORM_ACTION}:")),
            method: None,
        });
        let downloads = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .downloads(10)
            .expect("the listing must land");
        assert_eq!(downloads.len(), 1, "the store stays untouched");
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(
            text.contains("a.bin"),
            "the presented listing survives: {text}"
        );
    }

    #[test]
    fn should_preserve_the_query_across_a_download_delete() {
        // The query preservation (D145 — the D144 delete re-render's
        // refinement): the delete re-render carries the presented query
        // — the user keeps the search context across row deletions (the
        // survivor re-filters under the preserved query).
        let store = memory_store();
        seed_download(&store, "https://example.test/a", "a.bin", 0);
        seed_download(&store, "https://other.test/b", "b.bin", 1000);
        let seeded = store.downloads(10).expect("the seed must land").clone();
        assert_eq!(seeded.len(), 2, "both downloads seed");
        // The newest-first order (D142): the first row is `b.bin`.
        let drop_id = seeded[0].id.clone();
        let mut app = downloads_app(store, None);
        // The typed search — both rows match "test".
        app.cursor = Some(PhysicalPosition::new(PROBE_SEARCH_X, PROBE_SEARCH_Y));
        app.apply_click();
        app.apply_key(&Key::Character("test".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        // The delete action (the hand-built facts — the D144 shape).
        app.submit_downloads_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{DOWNLOAD_DELETE_FORM_ACTION}:{drop_id}")),
            method: None,
        });
        let remaining = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .downloads(10)
            .expect("the listing must land");
        assert_eq!(remaining.len(), 1, "the removed row is gone");
        assert_eq!(remaining[0].filename, "a.bin", "the survivor rides");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("a.bin"),
            "the re-rendered listing carries the survivor: {text}"
        );
        assert!(
            !text.contains("b.bin"),
            "the re-rendered listing drops the removed row: {text}"
        );
        let input = find_element(page.document(), "input").expect("the search input rides");
        assert_eq!(
            input.attribute("value"),
            Some("test"),
            "the query survives the delete re-render"
        );
    }

    #[test]
    fn should_clear_the_downloads_on_the_clear_action() {
        // The clear intercept (D146 — the D138 history-clear sibling
        // shape): the clear form's action token clears the store and
        // re-renders the empty shelf — the hand-built facts need no
        // parser-assigned form id (the action token decides, the D138
        // shape).
        let store = memory_store();
        seed_download(&store, "https://example.test/a", "a.bin", 0);
        seed_download(&store, "https://other.test/b", "b.bin", 1000);
        let mut app = downloads_app(store, None);
        app.submit_downloads_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(DOWNLOAD_CLEAR_FORM_ACTION.to_owned()),
            method: None,
        });
        let downloads = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .downloads(10)
            .expect("the listing must land");
        assert!(downloads.is_empty(), "the store cleared");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("NO DOWNLOADS"),
            "the empty state re-renders: {text}"
        );
    }

    #[test]
    fn should_preserve_the_query_across_the_download_clear() {
        // The query preservation (D145 over the D146 clear arm): the
        // clear re-render carries the presented query — the search
        // context survives the clear (the empty state + the query
        // baked into the search input).
        let store = memory_store();
        seed_download(&store, "https://example.test/a", "a.bin", 0);
        seed_download(&store, "https://other.test/b", "b.bin", 1000);
        let mut app = downloads_app(store, None);
        // The typed search — both rows match "test".
        app.cursor = Some(PhysicalPosition::new(PROBE_SEARCH_X, PROBE_SEARCH_Y));
        app.apply_click();
        app.apply_key(&Key::Character("test".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        // The clear action (the hand-built facts — the D146 shape).
        app.submit_downloads_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(DOWNLOAD_CLEAR_FORM_ACTION.to_owned()),
            method: None,
        });
        let downloads = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .downloads(10)
            .expect("the listing must land");
        assert!(downloads.is_empty(), "the store cleared");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("NO DOWNLOADS"),
            "the empty state re-renders: {text}"
        );
        let input = find_element(page.document(), "input").expect("the search input rides");
        assert_eq!(
            input.attribute("value"),
            Some("test"),
            "the query survives the clear re-render"
        );
    }

    #[test]
    fn should_redrive_the_transfer_on_the_retry_action() {
        // The retry arm's drive (leg 147 — features.md C6's "retry"):
        // the row's url rides the navigation surface's client (the
        // captured request = the row's url); the shell re-drives the
        // existing row (the failed redrive's record_failed clears the
        // seeded progress); the status failure re-records the terminal
        // Failed state (the 404 gate
        // fires before the directory write — the FS-free unit posture
        // rides); the listing re-renders (the row still rides — the
        // retry does not remove it).
        let store = memory_store();
        let id = seed_download(&store, "https://dl.test/a.bin", "a.bin", 1_000);
        store
            .update_download(&id, DownloadState::Failed, 512, Some(1024), Some(2_000))
            .expect("the failed row records");
        let (mock, captured) = NavMock::new_raw(&[(
            "https://dl.test/a.bin",
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
        )]);
        let mut app = downloads_app(store, Some(Navigation::new(mock)));
        app.downloads_dir = Some(PathBuf::from("/never/written"));
        app.submit_downloads_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{DOWNLOAD_RETRY_FORM_ACTION}:{id}")),
            method: None,
        });
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the retry drove one fetch");
        assert_eq!(requests[0].0, "https://dl.test/a.bin", "the row's url rode");
        let downloads = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .downloads(10)
            .expect("the listing must land");
        assert_eq!(downloads.len(), 1, "the retry re-drives the same row");
        assert_eq!(
            downloads[0].state,
            DownloadState::Failed,
            "the status failure re-records the terminal state"
        );
        assert_eq!(
            downloads[0].bytes_received, 0,
            "the redrive cleared the stale progress"
        );
        assert_eq!(downloads[0].total_bytes, None, "the stale total clears");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("a.bin"),
            "the re-rendered listing carries the row: {text}"
        );
    }

    #[test]
    fn should_not_redrive_a_download_that_is_not_failed() {
        // The state gate (leg 147): only a failed download retries (the
        // browser shape — the retry is the failed download's
        // affordance); a non-failed row's retry action reports and the
        // row stays untouched (the gate fires before any mutation — no
        // fetch, no reset).
        let store = memory_store();
        let id = seed_download(&store, "https://dl.test/a.bin", "a.bin", 1_000);
        store
            .update_download(&id, DownloadState::Running, 512, None, None)
            .expect("the progress write lands");
        let (mock, captured) = NavMock::new(&[("https://dl.test/a.bin", "<b>ABC</b>")]);
        let mut app = downloads_app(store, Some(Navigation::new(mock)));
        app.downloads_dir = Some(PathBuf::from("/never/written"));
        app.submit_downloads_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{DOWNLOAD_RETRY_FORM_ACTION}:{id}")),
            method: None,
        });
        assert!(
            captured
                .lock()
                .expect("the recorder is not poisoned")
                .is_empty(),
            "the gate fired before the fetch"
        );
        let downloads = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .downloads(10)
            .expect("the listing must land");
        assert_eq!(
            downloads[0].state,
            DownloadState::Running,
            "the row stays untouched"
        );
        assert_eq!(downloads[0].bytes_received, 512, "the progress stays");
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(text.contains("a.bin"), "the listing survives: {text}");
    }

    #[test]
    fn should_survive_a_download_retry_action_with_no_id() {
        // The empty-id guard (leg 147 — the D141/D144 sibling): the
        // retry action `rowser-downloads:retry:` carries no id after the
        // colon — the intercept reports and the page survives (the D26
        // posture: no store call, no re-render).
        let store = memory_store();
        seed_download(&store, "https://dl.test/a.bin", "a.bin", 1_000);
        let mut app = downloads_app(store, None);
        app.submit_downloads_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{DOWNLOAD_RETRY_FORM_ACTION}:")),
            method: None,
        });
        let downloads = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .downloads(10)
            .expect("the listing must land");
        assert_eq!(downloads.len(), 1, "the store stays untouched");
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(
            text.contains("a.bin"),
            "the presented listing survives: {text}"
        );
    }

    #[test]
    fn should_survive_a_download_retry_action_for_an_absent_download() {
        // The absent-row gate (leg 147): the retry action's id names no
        // recorded download — the intercept reports and the listing
        // re-renders from the store's state (the D26 posture; the row
        // the shelf carries stays).
        let store = memory_store();
        seed_download(&store, "https://dl.test/a.bin", "a.bin", 1_000);
        let mut app = downloads_app(store, None);
        app.submit_downloads_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!(
                "{DOWNLOAD_RETRY_FORM_ACTION}:01JR0000000000000000000000"
            )),
            method: None,
        });
        let downloads = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .downloads(10)
            .expect("the listing must land");
        assert_eq!(downloads.len(), 1, "the store stays untouched");
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(
            text.contains("a.bin"),
            "the re-rendered listing carries the row: {text}"
        );
    }

    #[test]
    fn should_survive_a_retry_without_a_downloads_directory() {
        // The directory-less gate (leg 147 — the D152 posture extends):
        // the failed row's retry with no downloads directory reports and
        // survives; the gate fires before the manager (the row stays
        // untouched — the redrive never rode).
        let store = memory_store();
        let id = seed_download(&store, "https://dl.test/a.bin", "a.bin", 1_000);
        store
            .update_download(&id, DownloadState::Failed, 512, Some(1024), Some(2_000))
            .expect("the failed row records");
        let (mock, captured) = NavMock::new(&[("https://dl.test/a.bin", "<b>ABC</b>")]);
        let mut app = downloads_app(store, Some(Navigation::new(mock)));
        // The helper's shape carries no downloads directory.
        app.submit_downloads_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{DOWNLOAD_RETRY_FORM_ACTION}:{id}")),
            method: None,
        });
        assert!(
            captured
                .lock()
                .expect("the recorder is not poisoned")
                .is_empty(),
            "the gate fired before the fetch"
        );
        let downloads = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .downloads(10)
            .expect("the listing must land");
        assert_eq!(downloads[0].state, DownloadState::Failed);
        assert_eq!(downloads[0].bytes_received, 512, "the row stays untouched");
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(text.contains("a.bin"), "the listing survives: {text}");
    }

    #[test]
    fn should_preserve_the_query_across_a_download_retry() {
        // The query preservation (D145 over the leg-147 retry arm): the
        // retry re-render carries the presented query — the search
        // context survives the retry (the row stays — the retry does not
        // remove it; the directory-less gate fires and the listing
        // re-renders with the query baked into the search input).
        let store = memory_store();
        let failed_id = seed_download(&store, "https://example.test/a", "a.bin", 1_000);
        store
            .update_download(&failed_id, DownloadState::Failed, 0, None, Some(2_000))
            .expect("the failed row records");
        seed_download(&store, "https://other.test/b", "b.bin", 2_000);
        let mut app = downloads_app(store, None);
        // The typed search — both rows match "test".
        app.cursor = Some(PhysicalPosition::new(PROBE_SEARCH_X, PROBE_SEARCH_Y));
        app.apply_click();
        app.apply_key(&Key::Character("test".into()));
        app.apply_key(&Key::Named(NamedKey::Enter));
        // The retry action (the hand-built facts — the D144 shape).
        app.submit_downloads_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{DOWNLOAD_RETRY_FORM_ACTION}:{failed_id}")),
            method: None,
        });
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(text.contains("a.bin"), "the retried row rides: {text}");
        assert!(text.contains("b.bin"), "the other row rides: {text}");
        let input = find_element(page.document(), "input").expect("the search input rides");
        assert_eq!(
            input.attribute("value"),
            Some("test"),
            "the query survives the retry re-render"
        );
    }

    #[test]
    fn should_render_the_indeterminate_progress_when_no_total_is_known() {
        // The indeterminate progress (D143 — the D149 units shape):
        // a running download without a total renders the received
        // shape (the browser's shelf shape for unknown sizes — no
        // percentage without a denominator).
        let store = memory_store();
        let id = seed_download(&store, "https://example.test/a", "a.bin", 0);
        store
            .update_download(&id, DownloadState::Running, 512, None, None)
            .expect("the progress write lands");
        let app = downloads_app(store, None);
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(text.contains("512 B"), "the indeterminate progress: {text}");
        assert!(text.contains("RUNNING"), "the state label rides: {text}");
    }

    #[test]
    fn should_render_the_determinate_progress_when_the_total_is_known() {
        // The determinate progress (D143 — the D149 shape): a known
        // total renders the received/total shape with the
        // human-readable units + the percentage (the D143 recorded
        // refinement closes).
        let store = memory_store();
        let id = seed_download(&store, "https://example.test/a", "a.bin", 0);
        store
            .update_download(&id, DownloadState::Running, 512, Some(1024), None)
            .expect("the progress write lands");
        let app = downloads_app(store, None);
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("512 B / 1.0 KB (50%)"),
            "the determinate progress: {text}"
        );
    }

    #[test]
    fn should_navigate_to_a_download_row_anchor() {
        // The row anchor's click (D153 over the D68 wiring): the
        // filename anchor navigates to the download's source URL through
        // the navigation surface, the windowed state rebuilds over the
        // fetched page, and the listing marker resets (the form intercept
        // never rides a document-source page).
        // Geometry (the D39 measure-before-derive discipline — the probe
        // dump settles it): the first row's anchor run spans the probe
        // coordinates below.
        let store = memory_store();
        seed_download(&store, "https://example.test/a", "a.bin", 0);
        let (mock, captured) = NavMock::new(&[("https://example.test/a", "<b>ABC</b>")]);
        let mut app = downloads_app(store, Some(Navigation::new(mock)));
        app.cursor = Some(PhysicalPosition::new(PROBE_LINK_X, PROBE_LINK_Y));
        app.apply_click();
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the row anchor navigated");
        assert_eq!(requests[0].0, "https://example.test/a");
        assert!(
            !app.downloads_page,
            "the navigation resets the listing marker"
        );
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string).as_deref(),
            Some("https://example.test/a"),
            "the base URL tracks the navigated page"
        );
        let page = app.page.expect("the presented page must exist");
        assert_eq!(
            document_text(page.document()),
            "ABC",
            "the fetched page presents"
        );
    }

    // --- leg 144: the download transfer v0 — the `<a download>` trigger --

    #[test]
    fn should_download_instead_of_navigating_when_the_link_carries_the_download_attribute() {
        // Leg 144 (the download transfer v0): an anchor carrying both
        // `href` and `download` rides the download path instead of the
        // navigation (the browser shape — the page declares the download).
        // The test shape carries no downloads directory (the FS-free unit
        // posture), so the gate fires before the manager: the navigation
        // surface never fetches, the presented page survives, and no row
        // lands (the click dispatch rides first — the D68/D70 ordering
        // posture).
        let (mock, captured) = NavMock::new(&[("http://dl.test/file.bin", "<b>FILE</b>")]);
        let mut app = app_navigating(
            "<body><a id=\"l\" href=\"http://dl.test/file.bin\" download=\"file.bin\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the url must parse")),
        );
        register_click_counter(&mut app, "l");
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_click();
        assert!(
            captured
                .lock()
                .expect("the recorder is not poisoned")
                .is_empty(),
            "the download path never fetches through the navigation surface"
        );
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "the click dispatches before the default action (the hit is real)"
        );
        assert_eq!(
            document_text(app.page.expect("the presented page must exist").document()),
            "D",
            "the presented page survives (the download is not a navigation)"
        );
        assert!(
            app.storage
                .as_ref()
                .expect("the injected store must be present")
                .downloads(10)
                .expect("the listing must land")
                .is_empty(),
            "the directory-less gate records no row"
        );
    }

    #[test]
    fn should_do_nothing_for_a_download_attribute_without_a_href() {
        // Leg 144: an anchor with the `download` attribute but no `href`
        // is not a link target (the D39 posture) — the click dispatches
        // (the hit is real) but nothing downloads and nothing navigates.
        let (mock, captured) = NavMock::new(&[]);
        let mut app = app_navigating(
            "<body><a id=\"l\" download=\"f.bin\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the url must parse")),
        );
        register_click_counter(&mut app, "l");
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_click();
        assert!(
            captured
                .lock()
                .expect("the recorder is not poisoned")
                .is_empty(),
            "no href — nothing fetches"
        );
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(1.0),
            "the hit is real (the dispatch rides)"
        );
        assert!(
            app.storage
                .as_ref()
                .expect("the injected store must be present")
                .downloads(10)
                .expect("the listing must land")
                .is_empty(),
            "no row records"
        );
    }

    #[test]
    fn should_download_on_enter_when_a_download_link_is_focused() {
        // Leg 144: the keyboard shape rides the same decision — Enter on
        // a focused download link takes the download path (the D70 shape
        // of the download-vs-navigate decision). The directory-less gate
        // fires on both the focusing click and the Enter.
        let (mock, captured) = NavMock::new(&[("http://dl.test/file.bin", "<b>FILE</b>")]);
        let mut app = app_navigating(
            "<body><a id=\"l\" href=\"http://dl.test/file.bin\" download=\"file.bin\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the url must parse")),
        );
        register_click_counter(&mut app, "l");
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_click();
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(
            captured
                .lock()
                .expect("the recorder is not poisoned")
                .is_empty(),
            "the download path never fetches on the keyboard shape either"
        );
        assert_eq!(
            script_hits(&mut app),
            rowser_script::ScriptValue::Number(2.0),
            "the focusing click + the Enter both dispatch"
        );
        assert_eq!(
            document_text(app.page.expect("the presented page must exist").document()),
            "D",
            "the presented page survives"
        );
    }
    // --- The omnibox (leg 150, D158) -----------------------------------------
    //
    // The band's second consumer: the address-bar input (features.md C2's
    // input slice). The click focuses the box (the buffer seeds at the
    // presented page's URL); the keyboard routes to the buffer while
    // focused; Enter submits the entry as a fresh top-level navigation
    // (the link-navigation sibling's shape); the fail-open gates report +
    // survive (the D26/D140 postures).

    /// Focuses the omnibox over a banded window (the shared test shape:
    /// the band rides, the resize re-lays out, the click lands on the
    /// box's interior).
    fn focus_omnibox_for_test(app: &mut WindowApp) {
        app.band_height = chrome::BAND_HEIGHT_PX;
        app.apply_resize(640, 360);
        app.cursor = Some(PhysicalPosition::new(300.0, 14.0));
        app.apply_click();
        assert!(app.omnibox_focused, "the band click focuses the box");
    }

    #[test]
    fn should_focus_the_omnibox_on_a_band_click() {
        // The click on the box's interior focuses the input; the buffer
        // seeds at the presented page's URL (the browser shape — the
        // user edits from the current URL).
        let mut app = app_over("<b>START</b>");
        app.base_url = Some(Url::parse("http://start.test/").expect("the test URL parses"));
        focus_omnibox_for_test(&mut app);
        assert_eq!(
            app.omnibox_text, "http://start.test/",
            "the buffer seeds at the base URL"
        );
        // A second click while focused is a no-op (the caret stays).
        app.apply_click();
        assert!(app.omnibox_focused, "the focused box stays focused");
        assert_eq!(
            app.omnibox_text, "http://start.test/",
            "the buffer survives the second click"
        );
    }

    #[test]
    fn should_unfocus_the_omnibox_on_a_click_away() {
        // The band's inert chrome (the gap) + the page region both drop
        // the focus (the browser shape: a click outside the box ends the
        // input); the buffer drops with it.
        let mut app = app_over("<b>START</b>");
        app.base_url = Some(Url::parse("http://start.test/").expect("the test URL parses"));
        focus_omnibox_for_test(&mut app);
        // The gap between the nav buttons (the band's inert chrome).
        app.cursor = Some(PhysicalPosition::new(26.0, 10.0));
        app.apply_click();
        assert!(!app.omnibox_focused, "the gap click unfocuses");
        assert!(app.omnibox_text.is_empty(), "the buffer drops");
        // Refocus, then click the page region.
        focus_omnibox_for_test(&mut app);
        app.cursor = Some(PhysicalPosition::new(300.0, 100.0));
        app.apply_click();
        assert!(!app.omnibox_focused, "the page click unfocuses");
        assert!(app.omnibox_text.is_empty(), "the buffer drops");
    }

    #[test]
    fn should_append_and_erase_typed_text_in_the_omnibox() {
        // Printable text appends; Backspace pops the last character
        // (the v0 editing vocabulary — the caret movement rides the
        // refinement list).
        let mut app = app_over("<b>START</b>");
        focus_omnibox_for_test(&mut app);
        app.apply_key(&Key::Character("h".into()));
        app.apply_key(&Key::Character("i".into()));
        assert_eq!(app.omnibox_text, "hi", "the typed text appends");
        app.apply_key(&Key::Named(NamedKey::Backspace));
        assert_eq!(app.omnibox_text, "h", "Backspace pops the last character");
    }

    #[test]
    fn should_unfocus_on_escape() {
        // Escape drops the focus (the browser shape) — the buffer drops.
        let mut app = app_over("<b>START</b>");
        app.base_url = Some(Url::parse("http://start.test/").expect("the test URL parses"));
        focus_omnibox_for_test(&mut app);
        app.apply_key(&Key::Named(NamedKey::Escape));
        assert!(!app.omnibox_focused, "Escape unfocuses");
        assert!(app.omnibox_text.is_empty(), "the buffer drops");
    }

    #[test]
    fn should_capture_the_keys_the_page_would_consume() {
        // The focused omnibox swallows the page's key vocabulary: 'b'
        // (the bookmark key) appends to the buffer instead of recording,
        // and the scroll keys never move the page.
        let mut app = app_over("<b>START</b>");
        // No base URL — the focus seeds an empty buffer (the typing
        // assertions read the buffer directly).
        focus_omnibox_for_test(&mut app);
        app.apply_key(&Key::Character("b".into()));
        assert_eq!(
            app.omnibox_text, "b",
            "the bookmark key rides the buffer, not the bookmark"
        );
        let offset_before = app.scroll.offset();
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(
            app.scroll.offset(),
            offset_before,
            "the scroll keys never ride while the omnibox is focused"
        );
    }

    #[test]
    fn should_navigate_to_the_typed_entry_on_enter() {
        // The full entry shape: Enter submits the trimmed buffer as a
        // fresh top-level navigation — the fetch rides the wire, the
        // target presents, the session stack pushes, the visit records
        // (the D137 site), and the focus drops (the unfocused paint
        // reads the new base URL).
        let (mock, captured) = NavMock::new(&[("http://target.test/", "<b>TARGET</b>")]);
        let mut app = app_navigating(
            "<b>START</b>",
            mock,
            Some(Url::parse("http://start.test/").expect("the test URL parses")),
        );
        focus_omnibox_for_test(&mut app);
        app.omnibox_text = "http://target.test/".to_string();
        app.apply_key(&Key::Named(NamedKey::Enter));
        // The focus drops + the buffer drops.
        assert!(!app.omnibox_focused, "the submit unfocuses");
        assert!(app.omnibox_text.is_empty(), "the buffer drops");
        // The target presents.
        let text = document_text(
            app.page
                .as_ref()
                .expect("the presented page must exist")
                .document(),
        );
        assert!(
            text.contains("TARGET"),
            "the target page presents: {text:?}"
        );
        // The fetch rode the wire once.
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the entry rode the wire once");
        assert_eq!(requests[0].0, "http://target.test/");
        // The session stack pushed the final URL (the D157 shape — the
        // empty stack starts, the navigation pushes its entry).
        assert_eq!(
            app.tabs[0].session_stack.len(),
            1,
            "the stack carries one entry"
        );
        assert_eq!(app.tabs[0].session_index, 0, "the cursor rides the entry");
        // The visit records (the D137 site).
        let visits = app
            .storage
            .as_ref()
            .expect("the store is injected")
            .visits(10)
            .expect("the visits read");
        assert_eq!(visits.len(), 1, "the navigation records one visit");
        assert_eq!(visits[0].url, "http://target.test/");
    }

    #[test]
    fn should_report_and_survive_on_an_unparseable_entry() {
        // The D65 parser requires the scheme: an unparseable entry
        // reports + survives — the focus stays (the user corrects), no
        // fetch rides, the page never changes. (The scheme inference +
        // the search fallback ride the refinement list.)
        let (mock, captured) = NavMock::new(&[("http://target.test/", "<b>TARGET</b>")]);
        let mut app = app_navigating(
            "<b>START</b>",
            mock,
            Some(Url::parse("http://start.test/").expect("the test URL parses")),
        );
        focus_omnibox_for_test(&mut app);
        app.omnibox_text = "not a url".to_string();
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(app.omnibox_focused, "the focus stays — the user corrects");
        assert_eq!(app.omnibox_text, "not a url", "the buffer survives");
        assert!(recorded(&captured).is_empty(), "no fetch rode the wire");
        let text = document_text(
            app.page
                .as_ref()
                .expect("the presented page must exist")
                .document(),
        );
        assert!(text.contains("START"), "the old page survives: {text:?}");
    }

    #[test]
    fn should_noop_on_an_empty_entry() {
        // An empty (or whitespace) entry is a silent no-op — the focus
        // stays, no fetch rides (the browser shape: the user keeps
        // typing).
        let (mock, captured) = NavMock::new(&[]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        focus_omnibox_for_test(&mut app);
        app.omnibox_text = "   ".to_string();
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(app.omnibox_focused, "the focus stays");
        assert!(recorded(&captured).is_empty(), "no fetch rode the wire");
    }

    #[test]
    fn should_report_and_survive_without_a_navigation_surface() {
        // The explicit-action fail-open (the D26/D140 postures): a
        // file/default window has no navigation surface — the entry
        // reports + the window survives (the focus stays).
        let mut app = app_over("<b>START</b>");
        focus_omnibox_for_test(&mut app);
        app.omnibox_text = "http://x.test/".to_string();
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(app.omnibox_focused, "the window survives the submit");
        let text = document_text(
            app.page
                .as_ref()
                .expect("the presented page must exist")
                .document(),
        );
        assert!(text.contains("START"), "the old page survives: {text:?}");
    }

    #[test]
    fn should_present_the_error_page_on_a_failed_entry() {
        // The failed fetch presents the error page (the D151 shape) +
        // unfocuses; the failed attempt records no visit (the D150
        // posture — an error page is not a navigation).
        let (mock, captured) = NavMock::new(&[]);
        let mut app = app_navigating(
            "<b>START</b>",
            mock,
            Some(Url::parse("http://start.test/").expect("the test URL parses")),
        );
        focus_omnibox_for_test(&mut app);
        app.omnibox_text = "http://missing.test/".to_string();
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(!app.omnibox_focused, "the failed submit unfocuses");
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the attempt rode the wire once");
        // The error page presents over the failed URL.
        let text = document_text(
            app.page
                .as_ref()
                .expect("the presented page must exist")
                .document(),
        );
        assert!(
            text.contains("http://missing.test/"),
            "the failed URL rides the error page: {text:?}"
        );
        assert!(text.contains("ERROR"), "the error band rides: {text:?}");
        // The failed attempt records no visit.
        let visits = app
            .storage
            .as_ref()
            .expect("the store is injected")
            .visits(10)
            .expect("the visits read");
        assert!(visits.is_empty(), "the error page records no visit");
    }

    #[test]
    fn should_paint_the_omnibox_with_the_page_url_at_rest() {
        // The paint pin (the D158 shape): the unfocused box reads the
        // presented page's URL; the focused box reads the buffer +
        // rides the caret.
        let mut app = app_over("<b>START</b>");
        app.band_height = chrome::BAND_HEIGHT_PX;
        app.apply_resize(640, 360);
        app.base_url = Some(Url::parse("http://start.test/").expect("the test URL parses"));
        app.present();
        // Unfocused: the URL's first glyph ('h' — the left stem) rides
        // the pen; no caret.
        assert_eq!(
            app.framebuffer.pixel(56, 9),
            Some(chrome::omnibox_text_color()),
            "the URL rides at rest"
        );
        assert_eq!(
            app.framebuffer.pixel(166, 9),
            Some(chrome::omnibox_fill()),
            "the unfocused box carries no caret"
        );
        // Focused: the buffer rides ('A' — the center column at the pen)
        // + the caret after it.
        focus_omnibox_for_test(&mut app);
        app.omnibox_text = "A".to_string();
        app.repaint();
        assert_eq!(
            app.framebuffer.pixel(56, 9),
            Some(chrome::omnibox_fill()),
            "the focused box paints the buffer, not the URL"
        );
        assert_eq!(
            app.framebuffer.pixel(58, 9),
            Some(chrome::omnibox_text_color()),
            "the buffer's glyph rides the pen"
        );
        // The caret: one text + 1*8 - 2 = 62.
        assert_eq!(
            app.framebuffer.pixel(62, 9),
            Some(chrome::omnibox_text_color()),
            "the caret rides after the buffer"
        );
    }

    // --- The omnibox suggestions (leg 151, D159) ------------------------------
    //
    // The C4 second half ("visited state feeds omnibox suggestions"): the
    // focused omnibox's buffer queries the bookmark + visit stores; the
    // panel rides below the band; the arrow keys move the selection; Enter
    // navigates to the selection (the buffer submit rides with no
    // selection); a row click navigates; a click away drops the panel.

    /// Seeds the suggestion fixture store (the shared test shape): two
    /// bookmarks (b newest) + three visits (a newest — the a-URL
    /// duplicates the bookmark, the dedup case).
    fn seed_suggestion_store(store: &Storage) {
        seed_bookmark(store, "http://example.test/b", Some("B page"), 2000);
        seed_bookmark(store, "http://example.test/a", None, 1000);
        seed_visit(store, "http://example.test/a", "example.test", None, 3000);
        seed_visit(store, "http://example.test/c", "example.test", None, 1500);
        seed_visit(store, "http://example.test/d", "example.test", None, 500);
    }

    /// The focused-suggestion test shape: the seeded store + the base URL
    /// the buffer seeds at (the query matches every seeded row).
    fn suggestion_app() -> WindowApp {
        let store = memory_store();
        seed_suggestion_store(&store);
        let mut app = app_over_with("<b>START</b>", None, Some(store), BTreeMap::new());
        app.base_url = Some(Url::parse("http://example.test/").expect("the test URL parses"));
        focus_omnibox_for_test(&mut app);
        app
    }

    #[test]
    fn should_suggest_the_matching_bookmarks_then_visits_on_focus() {
        // The focus seeds the panel from the buffer (the seeded URL):
        // the bookmarks ride first (newest-first within each), then the
        // visits — the duplicate URL (the a-visit) drops behind the
        // bookmark. The selection starts empty.
        let app = suggestion_app();
        assert_eq!(
            app.omnibox_suggestions,
            vec![
                "http://example.test/b".to_string(),
                "http://example.test/a".to_string(),
                "http://example.test/c".to_string(),
                "http://example.test/d".to_string(),
            ],
            "bookmarks ride first, then visits; the duplicate URL drops"
        );
        assert_eq!(app.omnibox_selected, None, "the selection starts empty");
    }

    #[test]
    fn should_refresh_suggestions_as_the_buffer_edits() {
        // The panel recomputes on every edit: a typed character narrows
        // the query (the match list empties + the selection resets);
        // Backspace restores the list. An empty list carries no
        // selection movement.
        let mut app = suggestion_app();
        assert_eq!(
            app.omnibox_suggestions.len(),
            4,
            "the focus seeds the panel"
        );
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(app.omnibox_selected, Some(0), "the selection rides Down");
        app.apply_key(&Key::Character("z".into()));
        assert!(
            app.omnibox_suggestions.is_empty(),
            "the typed character narrows the list to nothing"
        );
        assert_eq!(app.omnibox_selected, None, "the selection resets on edit");
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(
            app.omnibox_selected, None,
            "an empty list carries no selection"
        );
        app.apply_key(&Key::Named(NamedKey::Backspace));
        assert_eq!(
            app.omnibox_suggestions.len(),
            4,
            "Backspace restores the list"
        );
    }

    #[test]
    fn should_move_the_selection_with_the_arrow_keys() {
        // Down steps toward the first row (from no selection it rides
        // the first); Up steps toward the last (from no selection it
        // rides the last); both saturate at the ends.
        let mut app = suggestion_app();
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(
            app.omnibox_selected,
            Some(0),
            "Down from no selection rides the first row"
        );
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(app.omnibox_selected, Some(1), "Down steps the selection");
        app.apply_key(&Key::Named(NamedKey::ArrowUp));
        assert_eq!(app.omnibox_selected, Some(0), "Up steps the selection back");
        app.apply_key(&Key::Named(NamedKey::ArrowUp));
        assert_eq!(
            app.omnibox_selected,
            Some(0),
            "Up saturates at the first row"
        );
        // Escape drops the panel; the refocus reseeds it; Up from no
        // selection rides the last row; Down saturates there.
        app.apply_key(&Key::Named(NamedKey::Escape));
        focus_omnibox_for_test(&mut app);
        app.apply_key(&Key::Named(NamedKey::ArrowUp));
        assert_eq!(
            app.omnibox_selected,
            Some(3),
            "Up from no selection rides the last row"
        );
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(
            app.omnibox_selected,
            Some(3),
            "Down saturates at the last row"
        );
    }

    #[test]
    fn should_navigate_to_the_selected_suggestion_on_enter() {
        // The selection wins over the buffer: Enter navigates to the
        // selected row's URL (the fetch rides + the target presents + the
        // visit records); the focus + the panel drop.
        let (mock, captured) = NavMock::new(&[("http://example.test/c", "<b>C</b>")]);
        let mut app = app_navigating(
            "<b>START</b>",
            mock,
            Some(Url::parse("http://example.test/").expect("the test URL parses")),
        );
        seed_visit(
            app.storage.as_ref().expect("the store is injected"),
            "http://example.test/c",
            "example.test",
            None,
            1000,
        );
        focus_omnibox_for_test(&mut app);
        assert_eq!(
            app.omnibox_suggestions,
            vec!["http://example.test/c".to_string()],
            "the visit suggests the row"
        );
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(app.omnibox_selected, Some(0), "the selection rides Down");
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(!app.omnibox_focused, "the selection navigates unfocuses");
        assert!(
            app.omnibox_suggestions.is_empty(),
            "the panel drops with the focus"
        );
        let text = document_text(
            app.page
                .as_ref()
                .expect("the presented page must exist")
                .document(),
        );
        assert!(
            text.contains("C"),
            "the suggestion's target presents: {text:?}"
        );
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the suggestion rode the wire once");
        assert_eq!(requests[0].0, "http://example.test/c");
    }

    #[test]
    fn should_submit_the_buffer_when_no_suggestion_is_selected() {
        // The guard (the D158 behavior survives): with the panel open but
        // no selection, Enter submits the buffer — not the first row.
        let (mock, captured) = NavMock::new(&[("http://example.test/", "<b>START</b>")]);
        let mut app = app_navigating(
            "<b>START</b>",
            mock,
            Some(Url::parse("http://example.test/").expect("the test URL parses")),
        );
        seed_visit(
            app.storage.as_ref().expect("the store is injected"),
            "http://example.test/c",
            "example.test",
            None,
            1000,
        );
        focus_omnibox_for_test(&mut app);
        assert_eq!(
            app.omnibox_selected, None,
            "the selection starts empty — the buffer submit rides"
        );
        app.apply_key(&Key::Named(NamedKey::Enter));
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the buffer rode the wire once");
        assert_eq!(
            requests[0].0, "http://example.test/",
            "the buffer submits, not the suggestion"
        );
    }

    #[test]
    fn should_navigate_to_the_search_engine_on_an_unparseable_entry() {
        // The search fallback (leg 153, D161 — features.md C2): an
        // unparseable omnibox entry rides the settings store's search
        // engine — the typed query + Enter build the template's URL
        // (the encoded query) + the search navigates (the fetch rides +
        // the target presents + the visit records; the focus + the
        // panel drop — the D158 convergence shape).
        let (mock, captured) = NavMock::new(&[("https://search.test/?q=hello+world", "<b>S</b>")]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        seed_setting(
            app.storage.as_ref().expect("the store is injected"),
            "search_engine",
            "https://search.test/?q={searchTerms}",
        );
        focus_omnibox_for_test(&mut app);
        for ch in "hello world".chars() {
            app.apply_key(&Key::Character(ch.to_string().into()));
        }
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(!app.omnibox_focused, "the search navigates unfocuses");
        let text = document_text(
            app.page
                .as_ref()
                .expect("the presented page must exist")
                .document(),
        );
        assert!(text.contains("S"), "the search target presents: {text:?}");
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the search rode the wire once");
        assert_eq!(
            requests[0].0, "https://search.test/?q=hello+world",
            "the template's URL rode with the encoded query"
        );
    }

    #[test]
    fn should_keep_the_parse_failure_posture_when_no_search_engine_is_configured() {
        // The unset-engine posture (the D161 gate): an unparseable
        // entry with no search engine configured keeps the parse-failure
        // posture (no fetch rides; the focus stays — the user corrects;
        // the presented page survives).
        let (mock, captured) = NavMock::new(&[]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        focus_omnibox_for_test(&mut app);
        for ch in "hello".chars() {
            app.apply_key(&Key::Character(ch.to_string().into()));
        }
        app.apply_key(&Key::Named(NamedKey::Enter));
        assert!(
            recorded(&captured).is_empty(),
            "the unset engine fetches nothing"
        );
        assert!(
            app.omnibox_focused,
            "the focus stays on the failed entry (the user corrects)"
        );
        let text = document_text(
            app.page
                .as_ref()
                .expect("the presented page must exist")
                .document(),
        );
        assert!(
            text.contains("START"),
            "the presented page survives: {text:?}"
        );
    }

    #[test]
    fn should_navigate_to_a_clicked_suggestion_row() {
        // The panel intercepts the page region's clicks (the browser
        // shape — the dropdown rides over the content): a click on a row
        // navigates to the row's URL; the focus + the panel drop.
        let (mock, captured) = NavMock::new(&[("http://example.test/c", "<b>C</b>")]);
        let mut app = app_navigating(
            "<b>START</b>",
            mock,
            Some(Url::parse("http://example.test/").expect("the test URL parses")),
        );
        seed_visit(
            app.storage.as_ref().expect("the store is injected"),
            "http://example.test/c",
            "example.test",
            None,
            1000,
        );
        focus_omnibox_for_test(&mut app);
        // The row 0 tiles y 28..44 (the band's bottom edge + the row
        // height); the click rides the row's interior.
        app.cursor = Some(PhysicalPosition::new(300.0, 36.0));
        app.apply_click();
        assert!(!app.omnibox_focused, "the row click unfocuses");
        let requests = recorded(&captured);
        assert_eq!(requests.len(), 1, "the row rode the wire once");
        assert_eq!(requests[0].0, "http://example.test/c");
        let text = document_text(
            app.page
                .as_ref()
                .expect("the presented page must exist")
                .document(),
        );
        assert!(text.contains("C"), "the row's target presents: {text:?}");
    }

    #[test]
    fn should_drop_suggestions_on_a_click_away() {
        // A click outside the panel (the page region + the band's inert
        // chrome) drops the focus — the panel + the selection drop with
        // it (the D158 shape extends).
        let mut app = suggestion_app();
        assert!(!app.omnibox_suggestions.is_empty(), "the panel rides");
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        assert_eq!(app.omnibox_selected, Some(0), "the selection rides");
        // The page region below the panel.
        app.cursor = Some(PhysicalPosition::new(300.0, 200.0));
        app.apply_click();
        assert!(!app.omnibox_focused, "the page click unfocuses");
        assert!(
            app.omnibox_suggestions.is_empty(),
            "the panel drops with the focus"
        );
        assert_eq!(app.omnibox_selected, None, "the selection drops");
        // Refocus; the band's gap (the inert chrome) drops it too.
        focus_omnibox_for_test(&mut app);
        app.cursor = Some(PhysicalPosition::new(26.0, 10.0));
        app.apply_click();
        assert!(!app.omnibox_focused, "the gap click unfocuses");
        assert!(app.omnibox_suggestions.is_empty(), "the panel drops");
    }

    #[test]
    fn should_suggest_nothing_without_a_store() {
        // The absent-store gate (the D140 sibling posture — the store
        // open already reported): the panel stays empty + the focus
        // shape rides unchanged.
        let mut app = app_over("<b>START</b>");
        app.base_url = Some(Url::parse("http://example.test/").expect("the test URL parses"));
        focus_omnibox_for_test(&mut app);
        assert!(
            app.omnibox_suggestions.is_empty(),
            "the absent store suggests nothing"
        );
        assert_eq!(app.omnibox_selected, None, "the selection stays empty");
    }

    #[test]
    fn should_paint_the_suggestion_panel_while_focused() {
        // The window paint path (the D157/D158 consumer pattern rides):
        // the open panel rides the framebuffer below the band — the
        // selected row's highlight (the discriminable fill over the white
        // page background) + the glyph ink.
        let mut app = suggestion_app();
        app.apply_key(&Key::Named(NamedKey::ArrowDown));
        app.repaint();
        assert_eq!(
            app.framebuffer.pixel(300, 30),
            Some(chrome::suggestion_row_selected_color()),
            "the selected row's highlight rides below the band"
        );
        assert_eq!(
            app.framebuffer.pixel(56, 31),
            Some(chrome::omnibox_text_color()),
            "the row's glyph rides the pen"
        );
        // The unfocused window paints no panel — the page background
        // rides the rows (the white fill's sibling shape).
        app.unfocus_omnibox();
        app.repaint();
        assert_eq!(
            app.framebuffer.pixel(300, 30),
            Some(Color::WHITE),
            "the page background rides — no panel"
        );
        assert_eq!(
            app.framebuffer.pixel(56, 31),
            Some(Color::WHITE),
            "the glyph ink drops with the panel"
        );
    }

    /// Seeds one setting through the store (the test fixture shape —
    /// the D139 `seed_bookmark` sibling).
    fn seed_setting(store: &Storage, key: &str, value: &str) {
        store.set_setting(key, value).expect("the setting seeds");
    }

    /// Builds a windowed app presenting the internal settings page
    /// (D160 — the test shape): the store seeds the page (injected —
    /// the real profile never rides, the D137 posture), the optional
    /// navigation surface rides the established internal-page shape,
    /// and the `settings_page` marker arms the form intercept. The page
    /// builds through the same `settings_listing_html` +
    /// `build_script_surface` shape the `--settings` entry rides.
    fn settings_app(store: Storage, navigation: Option<Navigation>) -> WindowApp {
        let listing = settings_listing_html(Some(&store));
        let text = TextContext {
            font_data: SAMPLE_FONT,
            face_index: 0,
        };
        let page =
            content::build(&listing, SAMPLE_WIDTH, &text).expect("the pipeline must not fail");
        let scroll = ScrollState::new(page.content_height(), SAMPLE_HEIGHT as f32);
        let framebuffer = content::raster(&page, 0.0, SAMPLE_WIDTH, SAMPLE_HEIGHT);
        let mut storage = Some(store);
        let mut session = BTreeMap::new();
        let mut navigation = navigation;
        let (script, bound_origin, cookie_host, realm_signature) = build_script_surface(
            page.document(),
            "the settings page",
            None,
            navigation.as_mut(),
            &mut storage,
            &mut session,
        )
        .expect("the script surface builds");
        WindowApp {
            deadline: None,
            failure: None,
            window: None,
            window_id: None,
            renderer: None,
            degraded: false,
            page: Some(page),
            script: Some(script),
            script_epoch: Instant::now(),
            realm_signature: Some(realm_signature),
            navigation,
            base_url: None,
            control: None,
            control_stdio: None,
            control_http: None,
            webdriver: None,
            history_page: false,
            bookmarks_page: false,
            downloads_page: false,
            settings_page: true,
            presented_query: None,
            csp: None,
            csp_report_only: None,
            storage,
            storage_origin: bound_origin,
            session_storage: session,
            cookie_host,
            cookie_path: None,
            cookies_saved_revision: 0,
            downloads_dir: None,
            ws_connector: None,
            ws_sessions: Vec::new(),
            media_host: media::MediaHostState::new(),
            audio_sink: None,
            scroll,
            focus: FocusState::new(),
            form: FormState::new(),
            cursor: None,
            surface: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
            canvas: (SAMPLE_WIDTH, SAMPLE_HEIGHT),
            band_height: 0,
            theme: chrome::Theme::default(),
            tabs: vec![Tab::empty()],
            active_tab: 0,
            omnibox_focused: false,
            omnibox_text: String::new(),
            omnibox_suggestions: Vec::new(),
            omnibox_selected: None,
            context_menu: None,
            crash_probe: None,
            framebuffer,
        }
    }

    /// Resolves the first set form's value control (the D148
    /// `edit_form_controls` sibling shape): the run path + the form's
    /// facts (the action token carries the key — the D141/D148 grammar).
    fn settings_value_form_controls(page: &Page) -> (RunPath, rowser_layout::FormFacts) {
        fn walk(
            laid: &rowser_layout::LaidBox,
            prefix: &mut Vec<usize>,
        ) -> Option<(RunPath, rowser_layout::FormFacts)> {
            for (index, child) in laid.children.iter().enumerate() {
                match child {
                    rowser_layout::LaidChild::Block(block) => {
                        prefix.push(index);
                        if let Some(found) = walk(block, prefix) {
                            return Some(found);
                        }
                        prefix.pop();
                    }
                    rowser_layout::LaidChild::Inline(inline) => {
                        for (segment, segment_laid) in inline.segments.iter().enumerate() {
                            for (run_index, run) in segment_laid.runs.iter().enumerate() {
                                prefix.push(index);
                                prefix.push(segment);
                                prefix.push(run_index);
                                if let Some(facts) = run
                                    .identity
                                    .as_ref()
                                    .filter(|identity| {
                                        identity.name.as_deref() == Some(SET_VALUE_FIELD)
                                    })
                                    .and_then(|identity| identity.form.clone())
                                {
                                    return Some((prefix.clone(), facts));
                                }
                                prefix.pop();
                                prefix.pop();
                                prefix.pop();
                            }
                        }
                    }
                }
            }
            None
        }
        walk(&page.result().root, &mut Vec::new())
            .expect("the settings page carries a set form's value control")
    }

    #[test]
    fn should_present_the_settings_listing_from_the_store() {
        // The page presentation (D160): the known-keys vocabulary rides
        // as rows — the labels + the recorded values pre-fill the value
        // inputs (the unset entries ride empty — the D148 titleless
        // shape).
        let store = memory_store();
        seed_setting(&store, "search_engine", "https://search.test/?q=");
        let app = settings_app(store, None);
        assert!(app.settings_page, "the marker arms the form intercept");
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(text.contains("SETTINGS"), "the header rides: {text}");
        assert!(
            text.contains("Search engine")
                && text.contains("Homepage")
                && text.contains("Theme")
                && text.contains("Downloads directory"),
            "the known-keys rows ride: {text}"
        );
        // The recorded value pre-fills the row's value input (the value
        // rides as the input's attribute — the D148 label text is the
        // row's label, not the value).
        let input = find_element(page.document(), "input").expect("the value input rides");
        assert_eq!(
            input.attribute("value"),
            Some("https://search.test/?q="),
            "the recorded value pre-fills the input"
        );
    }

    #[test]
    fn should_render_unset_settings_with_empty_inputs() {
        // The unset shape (D160 — the D148 titleless-row sibling): no
        // setting recorded — every row rides with its label and the
        // value input rides empty (the settings page carries no empty
        // state — the v0 vocabulary is fixed and never empty).
        let app = settings_app(memory_store(), None);
        let page = app.page.expect("the presented page must exist");
        let text = document_text(page.document());
        assert!(
            text.contains("Search engine") && text.contains("Downloads directory"),
            "the rows ride: {text}"
        );
        let input = find_element(page.document(), "input").expect("the value input rides");
        assert_eq!(
            input.attribute("value"),
            Some(""),
            "the unset setting's input rides empty"
        );
    }

    #[test]
    fn should_write_the_setting_on_a_typed_edit() {
        // The set intercept (D160 — the D148 edit sibling shape): the
        // row set form's action token carries the key; the value edit
        // rides the live form state (the D71 collection shape — the
        // overlay seeds at the run text's end), the store writes the
        // trimmed value, and the re-rendered page carries the new
        // value.
        let store = memory_store();
        seed_setting(&store, "search_engine", "https://search.test/?q=");
        let (mock, captured) = NavMock::new(&[]);
        let mut app = settings_app(store, Some(Navigation::new(mock)));
        let (path, facts) =
            settings_value_form_controls(app.page.as_ref().expect("the presented page must exist"));
        assert!(
            app.form.apply_key(
                &path,
                "https://search.test/?q=",
                &FormKey::Character("x".into())
            ),
            "the value edit lands in the form state"
        );
        app.submit_settings_form(&facts);
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let storage = app
            .storage
            .as_ref()
            .expect("the injected store must be present");
        assert_eq!(
            storage
                .get_setting("search_engine")
                .expect("the read lands")
                .as_deref(),
            Some("https://search.test/?q=x"),
            "the edited value lands"
        );
        let page = app.page.expect("the presented page must exist");
        let input = find_element(page.document(), "input").expect("the value input rides");
        assert_eq!(
            input.attribute("value"),
            Some("https://search.test/?q=x"),
            "the re-rendered page carries the new value"
        );
    }

    #[test]
    fn should_clear_the_setting_when_the_value_is_empty() {
        // The empty-value normalization (D160 — the D148 title gate's
        // sibling shape): popping the pre-filled value to empty rides
        // `remove_setting` (the setting clears — the browser's
        // clear-the-field shape) instead of writing an empty value.
        let store = memory_store();
        let base = "https://search.test/?q=";
        seed_setting(&store, "search_engine", base);
        let (mock, captured) = NavMock::new(&[]);
        let mut app = settings_app(store, Some(Navigation::new(mock)));
        let (path, facts) =
            settings_value_form_controls(app.page.as_ref().expect("the presented page must exist"));
        for _ in 0..base.chars().count() {
            app.form.apply_key(&path, base, &FormKey::Backspace);
        }
        app.submit_settings_form(&facts);
        assert!(
            recorded(&captured).is_empty(),
            "the internal form never navigates"
        );
        let storage = app
            .storage
            .as_ref()
            .expect("the injected store must be present");
        assert_eq!(
            storage
                .get_setting("search_engine")
                .expect("the read lands"),
            None,
            "the empty value cleared the setting"
        );
        let page = app.page.expect("the presented page must exist");
        let input = find_element(page.document(), "input").expect("the value input rides");
        assert_eq!(
            input.attribute("value"),
            Some(""),
            "the re-rendered page carries the setting as unset"
        );
    }

    #[test]
    fn should_not_write_an_empty_key_on_the_set_action() {
        // The empty-key guard (D160 — the D141/D148 sibling shape): the
        // set action carried no key — the intercept reports and
        // survives (the D26 posture), the store was not written.
        let store = memory_store();
        seed_setting(&store, "theme", "dark");
        let mut app = settings_app(store, None);
        app.submit_settings_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some(format!("{SET_FORM_ACTION}:")),
            method: None,
        });
        let storage = app
            .storage
            .as_ref()
            .expect("the injected store must be present");
        assert_eq!(
            storage
                .get_setting("theme")
                .expect("the read lands")
                .as_deref(),
            Some("dark"),
            "the empty key wrote nothing"
        );
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(text.contains("SETTINGS"), "the page survives: {text}");
    }

    #[test]
    fn should_report_and_survive_on_an_unknown_action() {
        // The unknown-action posture (D160 — the D138/D140 sibling
        // shape): the token the intercept does not recognize reports
        // and the page survives.
        let mut app = settings_app(memory_store(), None);
        app.submit_settings_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: Some("rowser-settings:bogus".to_owned()),
            method: None,
        });
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(text.contains("SETTINGS"), "the page survives: {text}");
    }

    #[test]
    fn should_report_and_survive_when_no_action_rides() {
        // The missing-action posture (D160 — the D138 sibling shape):
        // the form carried no action — the intercept reports and the
        // page survives.
        let mut app = settings_app(memory_store(), None);
        app.submit_settings_form(&rowser_layout::FormFacts {
            form_index: 0,
            action: None,
            method: None,
        });
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(text.contains("SETTINGS"), "the page survives: {text}");
    }

    #[test]
    fn should_survive_a_set_without_a_store() {
        // The absent-store gate (D160 — the D138 fail-open posture):
        // the settings page carries no store (the open already
        // reported) — the set reports and the page re-renders from the
        // store-less state (every entry unset).
        let mut app = settings_app(memory_store(), None);
        app.storage = None;
        let (_path, facts) =
            settings_value_form_controls(app.page.as_ref().expect("the presented page must exist"));
        app.submit_settings_form(&facts);
        let text = document_text(app.page.expect("the page must survive").document());
        assert!(text.contains("SETTINGS"), "the page survives: {text}");
    }

    // --- The settings consumers (leg 153, D161) ------------------------------
    //
    // The D160 write spine's consumers: the omnibox search fallback
    // (features.md C2's "search fallback"), the bare-launch homepage
    // (C11), the chrome-band theme (C11), and the download-path
    // downloads directory (C11). The typed consumers decode the store's
    // opaque strings at their wiring (the D160 posture); the gates
    // report + survive (the D26/D140 postures).

    #[test]
    fn should_encode_the_search_query_as_urlencoded() {
        // The encoder (the D161 pure shape): the space rides `+`, the
        // unreserved set rides as-is, and every other byte rides `%XX`
        // over its UTF-8 encoding (the WHATWG urlencoded shape).
        assert_eq!(encode_search_query("hello world"), "hello+world");
        assert_eq!(encode_search_query("a&b=c"), "a%26b%3Dc");
        assert_eq!(encode_search_query("100%+pure"), "100%25%2Bpure");
        assert_eq!(encode_search_query("caf\u{e9}"), "caf%C3%A9");
        assert_eq!(encode_search_query("a-b_c.d*e"), "a-b_c.d*e");
        assert_eq!(encode_search_query(""), "");
    }

    #[test]
    fn should_build_the_search_url_from_the_template() {
        // The fallback (the D161 consumer): the template's placeholder
        // rides the encoded query (the OpenSearch shape — the browser
        // convention); the result parses as the search URL.
        let store = memory_store();
        seed_setting(
            &store,
            "search_engine",
            "https://search.test/?q={searchTerms}",
        );
        let app = app_over_with("<b>START</b>", None, Some(store), BTreeMap::new());
        let url = app
            .search_fallback_url("hello world")
            .expect("the template must build the search URL");
        assert_eq!(
            url.to_string(),
            "https://search.test/?q=hello+world",
            "the placeholder rides the encoded query"
        );
        let url = app
            .search_fallback_url("caf\u{e9}")
            .expect("the non-ASCII query must encode");
        assert_eq!(
            url.to_string(),
            "https://search.test/?q=caf%C3%A9",
            "the UTF-8 bytes ride %XX"
        );
    }

    #[test]
    fn should_return_none_when_the_search_engine_is_unset() {
        // The unset gate (the D161 posture): the user typed a search
        // but the engine is not configured — the fallback reports and
        // `None` rides (the caller keeps the parse report).
        let app = app_over_with("<b>START</b>", None, Some(memory_store()), BTreeMap::new());
        assert!(
            app.search_fallback_url("hello").is_none(),
            "the unset engine produces no search URL"
        );
    }

    #[test]
    fn should_fail_closed_when_the_template_carries_no_placeholder() {
        // The malformed-template gate (the D161 posture): the template
        // lacks the placeholder — the query parameter's name is never
        // guessed; the fallback fails closed.
        let store = memory_store();
        seed_setting(&store, "search_engine", "https://search.test/?q=");
        let app = app_over_with("<b>START</b>", None, Some(store), BTreeMap::new());
        assert!(
            app.search_fallback_url("hello").is_none(),
            "the placeholder-less template fails closed"
        );
    }

    #[test]
    fn should_return_none_when_the_search_fallback_has_no_store() {
        // The absent-store gate (the D161 posture — the suggestions'
        // sibling shape): no store — the fallback is silent (`None`
        // rides; the open already reported).
        let app = app_over_with("<b>START</b>", None, None, BTreeMap::new());
        assert!(
            app.search_fallback_url("hello").is_none(),
            "the absent store produces no search URL"
        );
    }

    #[test]
    fn should_read_the_theme_from_the_store() {
        // The theme consumer (the D161 decode): the store's opaque
        // value decodes case-insensitively (the D160 posture — the
        // typed consumer decodes at its wiring).
        let store = memory_store();
        seed_setting(&store, "theme", "dark");
        assert_eq!(read_theme(Some(&store)), chrome::Theme::Dark);
        seed_setting(&store, "theme", "LIGHT");
        assert_eq!(read_theme(Some(&store)), chrome::Theme::Light);
    }

    #[test]
    fn should_fall_back_to_the_light_theme_when_absent_or_unknown() {
        // The theme fallbacks (the D26 postures): the unset setting is
        // the normal shape (silent — the default rides); the unknown
        // value fails closed to the default; the absent store is
        // silent.
        let store = memory_store();
        assert_eq!(
            read_theme(Some(&store)),
            chrome::Theme::Light,
            "the unset setting rides the default"
        );
        seed_setting(&store, "theme", "sepia");
        assert_eq!(
            read_theme(Some(&store)),
            chrome::Theme::Light,
            "the unknown value fails closed to the default"
        );
        assert_eq!(
            read_theme(None),
            chrome::Theme::Light,
            "the absent store is silent"
        );
    }

    #[test]
    fn should_read_the_downloads_dir_from_the_store() {
        // The downloads-directory consumer (the D161 decode): the
        // absolute path rides as-is; the unset setting rides `None`
        // (the caller falls back to the profile default).
        let store = memory_store();
        assert_eq!(
            read_downloads_dir(Some(&store)),
            None,
            "the unset setting rides None"
        );
        seed_setting(&store, "downloads_dir", "/tmp/rowser-leg153");
        assert_eq!(
            read_downloads_dir(Some(&store)),
            Some(PathBuf::from("/tmp/rowser-leg153")),
            "the absolute path rides"
        );
    }

    #[test]
    fn should_fail_closed_on_a_relative_or_blank_downloads_dir() {
        // The downloads-directory gates (the D161 postures): the
        // relative path fails closed (the download destination is
        // never guessed); the blank value is corrupted-profile data
        // (silent — the profile default rides).
        let store = memory_store();
        seed_setting(&store, "downloads_dir", "relative/path");
        assert_eq!(
            read_downloads_dir(Some(&store)),
            None,
            "the relative path fails closed"
        );
        seed_setting(&store, "downloads_dir", "   ");
        assert_eq!(
            read_downloads_dir(Some(&store)),
            None,
            "the blank value rides None"
        );
        assert_eq!(read_downloads_dir(None), None, "the absent store is silent");
    }

    #[test]
    fn should_re_apply_the_theme_after_a_settings_write() {
        // The re-apply (the D161 browser shape): the settings write
        // re-resolves the theme immediately — the band never waits for
        // the next launch. The row-0 write triggers the re-apply; the
        // theme field moves from the helper's default to the store's
        // value.
        let store = memory_store();
        seed_setting(&store, "theme", "dark");
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = settings_app(store, Some(Navigation::new(mock)));
        assert_eq!(
            app.theme,
            chrome::Theme::Light,
            "the helper rides the default"
        );
        let (path, facts) =
            settings_value_form_controls(app.page.as_ref().expect("the presented page must exist"));
        assert!(
            app.form
                .apply_key(&path, "", &FormKey::Character("x".into())),
            "the row-0 write lands in the form state"
        );
        app.submit_settings_form(&facts);
        assert_eq!(
            app.theme,
            chrome::Theme::Dark,
            "the re-apply moved the theme from the store"
        );
    }

    #[test]
    fn should_re_apply_the_downloads_dir_after_a_settings_write() {
        // The re-apply (the D161 browser shape): the downloads
        // directory re-resolves after the write (the download path
        // never waits for the next launch).
        let store = memory_store();
        seed_setting(&store, "downloads_dir", "/tmp/rowser-leg153");
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = settings_app(store, Some(Navigation::new(mock)));
        let (path, facts) =
            settings_value_form_controls(app.page.as_ref().expect("the presented page must exist"));
        assert!(
            app.form
                .apply_key(&path, "", &FormKey::Character("x".into())),
            "the row-0 write lands in the form state"
        );
        app.submit_settings_form(&facts);
        assert_eq!(
            app.downloads_dir,
            Some(PathBuf::from("/tmp/rowser-leg153")),
            "the re-apply moved the downloads directory"
        );
    }

    #[test]
    fn should_reset_the_theme_to_the_default_when_the_setting_is_unset() {
        // The re-apply's clear shape (the D161 posture): the theme
        // setting unset — the re-apply resets the field to the default
        // (the clear-the-field shape's consumer end).
        let (mock, _captured) = NavMock::new(&[]);
        let mut app = settings_app(memory_store(), Some(Navigation::new(mock)));
        app.theme = chrome::Theme::Dark;
        let (path, facts) =
            settings_value_form_controls(app.page.as_ref().expect("the presented page must exist"));
        assert!(
            app.form
                .apply_key(&path, "", &FormKey::Character("x".into())),
            "the row-0 write lands in the form state"
        );
        app.submit_settings_form(&facts);
        assert_eq!(
            app.theme,
            chrome::Theme::Light,
            "the unset setting reset the theme to the default"
        );
    }

    // --- The crash-isolation pins (leg 157, D165 — the Phase 4
    // crash-isolation item's v0 shape: per-tab fault containment + the
    // C13 "crashed tab with reload" page) -------------------------------
    //
    // The pins ride the D165 crash-injection seam (the injection-seam
    // shape — the probe fires once via `take`, so the recovery pins
    // ride the real path after the capture).

    #[test]
    fn should_capture_a_panicking_navigation_and_present_the_crashed_tab_page() {
        // The D165 core shape: a navigation whose tab work panics is
        // captured at the containment seam — the process survives, the
        // crashed-tab page presents over the attempted URL (the C13
        // "crashed tab with reload" shape), and the navigation never
        // commits (the base URL resets — the D151 error-page posture).
        let (mock, _captured) = NavMock::new(&[("http://nav.test/b.html", "<b>B</b>")]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        app.crash_probe = Some("the injected boom".to_owned());
        // The bare anchor at the document origin (the D151 click shape —
        // the probe-settled geometry).
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        let page = app
            .page
            .as_ref()
            .expect("the crashed-tab page must present");
        let text = document_text(page.document());
        assert!(
            text.contains("http://nav.test/b.html"),
            "the crashed URL rides the page: {text:?}"
        );
        assert!(
            text.contains("TAB CRASHED"),
            "the crashed band rides: {text:?}"
        );
        assert_eq!(
            app.base_url, None,
            "the crashed-tab page carries no base URL"
        );
    }

    #[test]
    fn should_record_no_visit_for_the_crashed_tab_page() {
        // The crash presentation records no visit (the D150/D151 posture
        // — a crash presentation is not a navigation; the visits table
        // never grows the crashed attempt).
        let (mock, _captured) = NavMock::new(&[("http://nav.test/b.html", "<b>B</b>")]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        app.crash_probe = Some("the injected boom".to_owned());
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        let visits = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .visits(10)
            .expect("the visit read must not fail");
        assert!(
            visits.is_empty(),
            "the crash presentation records no visit: {visits:?}"
        );
    }

    #[test]
    fn should_keep_the_session_stack_when_the_navigation_crashes() {
        // The crash arm returns false — the caller's session-stack push
        // + the visit record never ride (the crash never pushes).
        let (mock, _captured) = NavMock::new(&[("http://nav.test/b.html", "<b>B</b>")]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        app.crash_probe = Some("the injected boom".to_owned());
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        let tab = &app.tabs[0];
        let urls: Vec<String> = tab.session_stack.iter().map(Url::to_string).collect();
        assert_eq!(
            urls,
            vec!["http://a.test/".to_owned(), "http://b.test/".to_owned()],
            "the crashed navigation never pushes the stack"
        );
        assert_eq!(tab.session_index, 1, "the cursor stays put");
    }

    #[test]
    fn should_move_the_session_cursor_and_present_the_crashed_page_when_the_session_move_crashes() {
        // The D157 posture extends to the crash: the session move rides
        // even when the tab work crashes (the cursor moves; the
        // crashed-tab page carries the failure).
        let (mock, _captured) = NavMock::new(&[("http://a.test/", "<b>A</b>")]);
        let mut app = app_navigating("<b>START</b>", mock, None);
        seed_session_stack(&mut app, &["http://a.test/", "http://b.test/"], 1);
        app.crash_probe = Some("the injected boom".to_owned());
        app.navigate_session(-1);
        assert_eq!(
            app.tabs[0].session_index, 0,
            "the cursor moves even when the tab work crashes"
        );
        let page = app
            .page
            .as_ref()
            .expect("the crashed-tab page must present");
        let text = document_text(page.document());
        assert!(
            text.contains("http://a.test/"),
            "the crashed URL rides the page: {text:?}"
        );
        assert!(
            text.contains("TAB CRASHED"),
            "the crashed band rides: {text:?}"
        );
    }

    #[test]
    fn should_keep_the_strip_put_when_the_background_build_crashes() {
        // The background-build arm: a panicking build is captured — the
        // strip stays put (the D163 posture — the report rides the
        // host-side log; the presented page survives).
        let (mock, _captured) = NavMock::new(&[("http://b.test/", "<b>B</b>")]);
        let mut app = app_navigating(
            "<body><a href=\"http://b.test/\">D</a></body>",
            mock,
            Some(Url::parse("http://nav.test/a.html").expect("the test URL parses")),
        );
        app.crash_probe = Some("the injected boom".to_owned());
        app.cursor = Some(PhysicalPosition::new(2.0, 8.0));
        app.apply_middle_click();
        assert_eq!(app.tabs.len(), 1, "the strip stays put (the D163 posture)");
        assert_eq!(app.active_tab, 0, "the active tab never switches");
        assert_eq!(
            document_text(app.page.expect("the presented page must exist").document()),
            "D",
            "the presented page survives the captured build"
        );
    }

    #[test]
    fn should_recover_the_crashed_tab_through_a_fresh_navigation() {
        // The recovery shape: the crash probe fires once (the `take`
        // shape) — the reload navigation rides the real path: the page
        // presents, the base URL rides, the visit records (the D157/D137
        // tails). The crashed page's RELOAD href resolves through the
        // absolute-only branch (the D151 RETRY shape).
        let (mock, _captured) = NavMock::new(&[("http://nav.test/b.html", "<b>B</b>")]);
        let mut app = app_navigating("<a href=\"http://nav.test/b.html\">AB</a>", mock, None);
        app.crash_probe = Some("the injected boom".to_owned());
        app.cursor = Some(PhysicalPosition::new(5.0, 8.0));
        app.apply_click();
        assert!(
            app.resolve_link_url("http://nav.test/b.html").is_some(),
            "the reload href resolves without a base"
        );
        // The reload navigation rides the real path (the probe fired
        // once — the take shape): the tab recovers.
        app.apply_navigated_result(navigation_result_with_headers(&[]));
        let text = document_text(app.page.expect("the recovered page must exist").document());
        assert!(text.contains("AB"), "the recovered page presents: {text:?}");
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string),
            Some("http://nav.test/".to_owned()),
            "the recovered navigation carries its base URL"
        );
        let visits = app
            .storage
            .as_ref()
            .expect("the injected store must be present")
            .visits(10)
            .expect("the visit read must not fail");
        assert_eq!(
            visits.len(),
            1,
            "the recovery navigation records its visit: {visits:?}"
        );
    }

    // --- the media host wiring (leg 165, D173) ----------------------------

    /// Builds one RIFF chunk: the 4-byte tag + the little-endian size +
    /// the body (+ one padding byte when the body is odd — the RIFF
    /// word-alignment rule — the D168/D171 fixture shape).
    fn wav_chunk(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = tag.to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    /// A minimal valid 16-bit mono 8 kHz WAV carrying exactly one second
    /// of data (8,000 frames = 16,000 bytes — the D171 fixture shape).
    fn one_second_wav() -> Vec<u8> {
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&1u16.to_le_bytes()); // PCM format tag
        fmt.extend_from_slice(&1u16.to_le_bytes()); // mono
        fmt.extend_from_slice(&8_000u32.to_le_bytes()); // sample rate
        fmt.extend_from_slice(&16_000u32.to_le_bytes()); // byte rate
        fmt.extend_from_slice(&2u16.to_le_bytes()); // block align
        fmt.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        let mut body = b"WAVE".to_vec();
        body.extend_from_slice(&wav_chunk(b"fmt ", &fmt));
        body.extend_from_slice(&wav_chunk(b"data", &vec![0u8; 16_000]));
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// Standard-alphabet base64 (the D169 wiring-pin shape).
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

    /// A one-second WAV as a `data:` URL with the inline mediatype (the
    /// v0 end-to-end proof shape — the fetched-resource mediatype seam
    /// has not landed — the D170/D171 recorded refinement).
    fn data_url_wav() -> String {
        format!("data:audio/wav;base64,{}", base64_of(&one_second_wav()))
    }

    /// A one-second mono 8 kHz WAV at half-scale (the D195 gain-pin
    /// fixture — every i16 sample rides 16384, the D168 view's 0.5:
    /// the gain bands distinguishable at the push side).
    fn tone_wav() -> Vec<u8> {
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&1u16.to_le_bytes()); // PCM format tag
        fmt.extend_from_slice(&1u16.to_le_bytes()); // mono
        fmt.extend_from_slice(&8_000u32.to_le_bytes()); // sample rate
        fmt.extend_from_slice(&16_000u32.to_le_bytes()); // byte rate
        fmt.extend_from_slice(&2u16.to_le_bytes()); // block align
        fmt.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        // 8_000 half-scale samples: the LE i16 16384 byte pair repeated.
        let data: Vec<u8> = (0..8_000).flat_map(|_| [0x00u8, 0x40]).collect();
        let mut body = b"WAVE".to_vec();
        body.extend_from_slice(&wav_chunk(b"fmt ", &fmt));
        body.extend_from_slice(&wav_chunk(b"data", &data));
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// The half-scale tone as a `data:` URL (the D195 gain-pin shape).
    fn data_url_tone_wav() -> String {
        format!("data:audio/wav;base64,{}", base64_of(&tone_wav()))
    }

    /// The minimal WebM fixture (the D193 hand-built-bytes shape — the
    /// D168 wav-builder precedent — FS-free): the EBML header (the
    /// `webm` DocType) + the Segment with the 1 MHz scale + the 1000.0
    /// f64 duration (the 1.0-second shape — the measured ffmpeg token
    /// shape rides).
    fn minimal_webm() -> Vec<u8> {
        fn id_bytes(id: u64) -> Vec<u8> {
            let width = (1u32..=8)
                .find(|&w| id < (1u64 << (7 * (w + 1))))
                .expect("the ID fits the 8-byte width");
            (0..width).rev().map(|s| (id >> (8 * s)) as u8).collect()
        }
        fn size_bytes(value: usize) -> Vec<u8> {
            let value = value as u64;
            let width = (1u32..=8)
                .find(|&w| value < (1u64 << (7 * w)) - 1)
                .expect("the size fits the 8-byte width");
            let marker = 1u8 << (8 - width);
            let mut out = vec![(value >> (8 * (width - 1))) as u8 | marker];
            out.extend((0..width - 1).rev().map(|s| (value >> (8 * s)) as u8));
            out
        }
        fn el(id: u64, body: &[u8]) -> Vec<u8> {
            let mut out = id_bytes(id);
            out.extend_from_slice(&size_bytes(body.len()));
            out.extend_from_slice(body);
            out
        }
        fn uint_el(id: u64, value: u64) -> Vec<u8> {
            let bytes = value.to_be_bytes();
            let first = bytes.iter().position(|&b| b != 0).expect("non-zero");
            el(id, &bytes[first..])
        }
        let mut header = uint_el(0x4286, 1); // EBMLVersion
        header.extend_from_slice(&el(0x4282, b"webm")); // DocType
        let ebml = el(0x1A45DFA3, &header);
        let mut info = uint_el(0x2AD7B1, 1_000_000); // TimestampScale
        info.extend_from_slice(&el(0x4489, &1000.0f64.to_be_bytes())); // Duration
        let info = el(0x1549A966, &info);
        let segment = el(0x18538067, &info);
        [ebml, segment].concat()
    }

    /// A minimal WebM as a `data:` URL with the inline mediatype (the
    /// D193 e2e proof shape — the `bench/video.html` `test.webm`
    /// file-band shape's container-band sibling).
    fn data_url_webm() -> String {
        format!("data:video/webm;base64,{}", base64_of(&minimal_webm()))
    }

    /// Evaluates `source` on the app's realm (the test seam — the pins
    /// read the JS-observable element state).
    fn eval_app(app: &mut WindowApp, source: &str) -> ScriptValue {
        app.script
            .as_mut()
            .expect("the windowed app owns a script surface")
            .evaluate(source)
            .unwrap_or_else(|err| panic!("valid source expected: {err:?}"))
    }

    /// A 404 raw response (the failed-media-fetch test shape).
    fn not_found_response() -> Vec<u8> {
        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec()
    }

    #[test]
    fn should_drive_a_data_url_media_load_through_the_tick() {
        // The client-less posture: the file/default entries carry no
        // navigation surface — the data: band rides it (the D173 reshape).
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"></video>",
            data_url_wav()
        ));
        eval_app(
            &mut app,
            "var v = document.getElementById('v'); window.__got = ''; \
             v.addEventListener('loadstart', function () { window.__got += 'loadstart'; }); \
             v.addEventListener('loadedmetadata', function () { window.__got += ',loadedmetadata'; });",
        );
        app.tick_scripts_at(0);
        assert_eq!(
            eval_app(&mut app, "window.__got"),
            ScriptValue::String("loadstart,loadedmetadata".to_owned()),
            "the tick drives the pending load: the seeded loadstart + the \
             metadata feed's loadedmetadata deliver (the D172 feed seam)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').duration"),
            ScriptValue::Number(1.0),
            "the decoder duration feeds the element (the D171 pipeline)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').paused"),
            ScriptValue::Boolean(true),
            "the element rides paused after the metadata (no autoplay)"
        );
    }

    #[test]
    fn should_drive_a_data_url_webm_load_through_the_tick() {
        // The D193 container layer rides the D173 host-wiring shape: the
        // data-url WebM reaches the dispatch as `video/webm`, the demux
        // notes its duration through the metadata feed — the
        // `bench/video.html` `test.webm` shape's container band.
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"></video>",
            data_url_webm()
        ));
        eval_app(
            &mut app,
            "var v = document.getElementById('v'); window.__got = ''; \
             v.addEventListener('loadedmetadata', function () { window.__got += 'loadedmetadata'; });",
        );
        app.tick_scripts_at(0);
        assert_eq!(
            eval_app(&mut app, "window.__got"),
            ScriptValue::String("loadedmetadata".to_owned()),
            "the tick drives the pending webm load: the metadata feed \
             delivers (the D193 demux)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').duration"),
            ScriptValue::Number(1.0),
            "the demuxed duration feeds the element (the D193 container layer)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').paused"),
            ScriptValue::Boolean(true),
            "the element rides paused after the metadata (no autoplay)"
        );
    }

    // --- the D195 audio output seat ---------------------------------------

    /// The recording sink's shared data (the pins read it after the
    /// tick — the Rc<RefCell> shape keeps the sink injectable while the
    /// app holds the `Box<dyn AudioSink>`).
    #[derive(Default)]
    struct RecordingData {
        samples: Vec<f32>,
        flushes: usize,
    }

    /// A recording sink (the D195 test-double shape — the pins observe
    /// the pushed samples + the flush count without a device; the
    /// hermetic posture keeps unit tests IO-free).
    struct RecordingSink {
        shared: Rc<RefCell<RecordingData>>,
    }

    impl RecordingSink {
        fn new(shared: Rc<RefCell<RecordingData>>) -> Self {
            Self { shared }
        }
    }

    impl rowser_media::output::AudioSink for RecordingSink {
        fn write_samples(&mut self, samples: &[f32]) {
            self.shared.borrow_mut().samples.extend_from_slice(samples);
        }

        fn flush(&mut self) {
            self.shared.borrow_mut().flushes += 1;
        }
    }

    /// Builds an app with a recording sink injected + the shared handle
    /// back (the D195 pin shape).
    fn app_with_recorder(html: &str) -> (WindowApp, Rc<RefCell<RecordingData>>) {
        let shared = Rc::new(RefCell::new(RecordingData::default()));
        let mut app = app_over(html);
        app.audio_sink = Some(Box::new(RecordingSink::new(Rc::clone(&shared))));
        (app, shared)
    }

    #[test]
    fn should_push_the_decoded_wav_payload_through_the_sink_when_playing() {
        // The autoplay seat: the tick drives the load (the D173 feed —
        // autoplay starts playback), the output pass primes the queue at
        // the playhead, and the steady tick pushes the advanced window
        // (the D195 shape — the half-scale tone rides the gain 1.0).
        let (mut app, shared) = app_with_recorder(&format!(
            "<audio id=\"a\" src=\"{}\" autoplay></audio>",
            data_url_tone_wav()
        ));
        app.tick_scripts_at(0);
        {
            let data = shared.borrow();
            assert_eq!(
                data.samples.len(),
                4_000,
                "the prime window rides the 0.5 s lookahead (8 kHz mono)"
            );
            assert_eq!(data.samples[0], 0.5, "the tone rides the gain 1.0");
            assert_eq!(data.flushes, 1, "the prime band flushes once");
        }
        app.tick_scripts_at(100);
        {
            let data = shared.borrow();
            assert_eq!(
                data.samples.len(),
                4_800,
                "the steady tick pushes the advanced window (100 ms × 8 kHz)"
            );
            assert_eq!(data.flushes, 1, "the steady band rides no flush");
        }
    }

    #[test]
    fn should_apply_the_muted_gain_at_the_push_side() {
        let (mut app, shared) = app_with_recorder(&format!(
            "<audio id=\"a\" src=\"{}\" autoplay muted></audio>",
            data_url_tone_wav()
        ));
        app.tick_scripts_at(0);
        let data = shared.borrow();
        assert_eq!(data.samples.len(), 4_000);
        assert!(
            data.samples.iter().all(|&sample| sample == 0.0),
            "the muted posture rides the silence gain"
        );
    }

    #[test]
    fn should_apply_the_volume_gain_at_the_push_side() {
        let (mut app, shared) = app_with_recorder(&format!(
            "<audio id=\"a\" src=\"{}\" autoplay></audio>",
            data_url_tone_wav()
        ));
        eval_app(&mut app, "document.getElementById('a').volume = 0.5;");
        app.tick_scripts_at(0);
        let data = shared.borrow();
        assert_eq!(data.samples.len(), 4_000);
        assert!(
            data.samples
                .iter()
                .all(|&sample| (sample - 0.25).abs() < 1e-6),
            "the half volume scales the 0.5 tone to 0.25"
        );
    }

    #[test]
    fn should_not_push_when_the_playback_rate_leaves_normal() {
        let (mut app, shared) = app_with_recorder(&format!(
            "<audio id=\"a\" src=\"{}\" autoplay></audio>",
            data_url_tone_wav()
        ));
        app.tick_scripts_at(0);
        eval_app(&mut app, "document.getElementById('a').playbackRate = 2.0;");
        app.tick_scripts_at(100);
        let data = shared.borrow();
        assert_eq!(
            data.samples.len(),
            4_000,
            "the v0 seat plays at the normal rate only — the rate-2 \
             element rides no further push (the recorded refinement)"
        );
    }

    #[test]
    fn should_flush_the_queue_when_the_element_pauses() {
        let (mut app, shared) = app_with_recorder(&format!(
            "<audio id=\"a\" src=\"{}\" autoplay></audio>",
            data_url_tone_wav()
        ));
        app.tick_scripts_at(0);
        eval_app(&mut app, "document.getElementById('a').pause();");
        app.tick_scripts_at(100);
        let data = shared.borrow();
        assert_eq!(
            data.flushes, 2,
            "the pause transition flushes the queued audio (the browser's \
             cut shape — the prime + the pause)"
        );
        assert_eq!(data.samples.len(), 4_000, "no push rides the pause");
    }

    #[test]
    fn should_reprime_the_queue_on_a_seek_discontinuity() {
        let (mut app, shared) = app_with_recorder(&format!(
            "<audio id=\"a\" src=\"{}\" autoplay></audio>",
            data_url_tone_wav()
        ));
        app.tick_scripts_at(0);
        eval_app(&mut app, "document.getElementById('a').currentTime = 0.5;");
        app.tick_scripts_at(100);
        let data = shared.borrow();
        // The seek to 0.5 + the 100 ms clock delta land at 0.6 s = 4_800
        // frames; the discontinuity band re-primes [4_800, 8_000).
        assert_eq!(data.flushes, 2, "the seek re-primes with a flush");
        assert_eq!(
            data.samples.len(),
            7_200,
            "the prime (4_000) + the re-prime window (3_200 — clamped to \
             the payload end)"
        );
    }

    #[test]
    fn should_flush_the_previous_payload_on_a_reloaded_source() {
        let (mut app, shared) = app_with_recorder(&format!(
            "<audio id=\"a\" src=\"{}\" autoplay></audio>",
            data_url_tone_wav()
        ));
        app.tick_scripts_at(0);
        // The re-load: the new source claims the drive gate — the
        // previous payload's queued audio must not ride the new load.
        eval_app(
            &mut app,
            &format!("document.getElementById('a').src = '{}';", data_url_webm()),
        );
        app.tick_scripts_at(100);
        let data = shared.borrow();
        assert!(
            data.flushes >= 2,
            "the re-load flushes the previous payload's audio (the prime \
             + the re-load stop)"
        );
    }

    #[test]
    fn should_drive_a_data_url_wav_load_to_a_pcm_payload() {
        // The D195 drive-outcome shape: the WAV family exposes the
        // decoded payload; the WebM family reports `None` (the codec
        // decoders ride later legs — the D193/D194 recorded maps).
        let intent = MediaLoadIntent {
            which: 0,
            kind: "audio".to_owned(),
            src: Some(data_url_wav()),
            state: "loading".to_owned(),
            current_time: 0.0,
            volume: 1.0,
            muted: false,
            playback_rate: 1.0,
        };
        let outcome = media::drive_load(&intent, None, None, 0).expect("the data-url wav drives");
        assert_eq!(outcome.duration, Some(1.0));
        let pcm = outcome.pcm.expect("the wav family exposes its payload");
        assert_eq!(pcm.sample_rate, 8_000);
        assert_eq!(pcm.channels, 1);
        assert_eq!(pcm.samples.len(), 8_000);

        let webm_intent = MediaLoadIntent {
            which: 0,
            kind: "audio".to_owned(),
            src: Some(data_url_webm()),
            state: "loading".to_owned(),
            current_time: 0.0,
            volume: 1.0,
            muted: false,
            playback_rate: 1.0,
        };
        let outcome = media::drive_load(&webm_intent, None, None, 0).expect("the webm drives");
        assert!(
            outcome.pcm.is_none(),
            "the webm family reports no payload at v0"
        );
    }

    #[test]
    fn should_render_a_controls_video_page_with_its_live_state() {
        // The D177 end-to-end shape: the tick drives the data-url WAV
        // load (the D173 feed — duration 1.0, paused, zero position); the
        // repaint rides the realm's display state through the media paint
        // layer into the framebuffer (the video area + the controls
        // bar's glyph/track/text).
        let mut app = app_over(&format!(
            "<video controls src=\"{}\"></video>",
            data_url_wav()
        ));
        app.tick_scripts_at(0);
        app.repaint();
        let black = Color::new(0, 0, 0, 255);
        assert_eq!(
            app.framebuffer.pixel(150, 60),
            Some(black),
            "the video area placeholder covers the box"
        );
        let bar = Color::new(40, 40, 40, 255);
        assert_eq!(
            app.framebuffer.pixel(150, 125),
            Some(bar),
            "the controls bar rides the box's bottom 28 px"
        );
        let track = Color::new(100, 100, 100, 255);
        assert_eq!(
            app.framebuffer.pixel(100, 135),
            Some(track),
            "the progress track rides between the button zone and the text"
        );
        let white = Color::new(255, 255, 255, 255);
        assert_eq!(
            app.framebuffer.pixel(10, 135),
            Some(white),
            "the paused state rides the play glyph's triangle"
        );
        assert_eq!(
            app.framebuffer.pixel(264, 131),
            Some(white),
            "the known duration rides the time text (the '0' of 0:01)"
        );
    }

    #[test]
    fn should_start_playback_when_autoplay_rides_the_data_url_load() {
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\" autoplay></video>",
            data_url_wav()
        ));
        eval_app(
            &mut app,
            "var v = document.getElementById('v'); window.__got = ''; \
             v.addEventListener('play', function () { window.__got += 'play'; });",
        );
        app.tick_scripts_at(0);
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').paused"),
            ScriptValue::Boolean(false),
            "autoplay starts playback at the metadata seam (the D167 shape)"
        );
        assert_eq!(
            eval_app(&mut app, "window.__got"),
            ScriptValue::String("play".to_owned()),
            "the play event delivers"
        );
    }

    #[test]
    fn should_advance_the_clock_and_fire_ended_for_a_playing_element() {
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"></video>",
            data_url_wav()
        ));
        eval_app(
            &mut app,
            "var v = document.getElementById('v'); window.__got = ''; \
             v.addEventListener('timeupdate', function () { window.__got += 'timeupdate'; }); \
             v.addEventListener('ended', function () { window.__got += ',ended'; });",
        );
        // The first tick drives the load (the metadata feed — paused);
        // the play rides between ticks; the second advances the
        // one-second clock to the end.
        app.tick_scripts_at(0);
        eval_app(&mut app, "document.getElementById('v').play();");
        app.tick_scripts_at(1000);
        assert_eq!(
            eval_app(&mut app, "window.__got"),
            ScriptValue::String("timeupdate,ended".to_owned()),
            "the clock advance fires the timeupdate + the end fires ended"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').currentTime"),
            ScriptValue::Number(1.0),
            "the position clamps at the duration (the D167 end shape)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').paused"),
            ScriptValue::Boolean(true),
            "the ended posture reads paused (the D167 shape)"
        );
    }

    #[test]
    fn should_restart_at_zero_without_ended_when_loop_rides() {
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\" autoplay loop></video>",
            data_url_wav()
        ));
        eval_app(
            &mut app,
            "var v = document.getElementById('v'); window.__got = ''; \
             v.addEventListener('ended', function () { window.__got += 'ended'; }); \
             v.addEventListener('timeupdate', function () { window.__got += 'timeupdate'; });",
        );
        app.tick_scripts_at(0);
        app.tick_scripts_at(1500);
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').currentTime"),
            ScriptValue::Number(0.0),
            "the loop restarts at zero (the D167 shape — the remainder does \
             not carry)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').paused"),
            ScriptValue::Boolean(false),
            "playback keeps playing across the loop"
        );
        assert_eq!(
            eval_app(&mut app, "window.__got"),
            ScriptValue::String("timeupdate".to_owned()),
            "the loop fires the timeupdate without the ended"
        );
    }

    #[test]
    fn should_not_redrive_a_failed_media_source() {
        let (mock, captured) =
            NavMock::new_raw(&[("http://media.test/tone.wav", not_found_response())]);
        let mut app = app_navigating(
            "<video id=\"v\" src=\"http://media.test/tone.wav\"></video>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        app.tick_scripts_at(0);
        assert_eq!(
            captured
                .lock()
                .expect("the recorder mutex is not poisoned")
                .len(),
            1,
            "the failed source's drive record stops the re-drive (the \
             fail-closed posture keeps the loading gate — the tick would \
             otherwise re-fetch every pass)"
        );
        assert_eq!(
            eval_app(
                &mut app,
                "Number.isNaN(document.getElementById('v').duration)"
            ),
            ScriptValue::Boolean(true),
            "the failed load leaves the element in the loading gate (the \
             recorded no-error-posture shape)"
        );
    }

    #[test]
    fn should_redrive_when_the_source_changes() {
        let (mock, captured) = NavMock::new_raw(&[
            ("http://media.test/a.wav", not_found_response()),
            ("http://media.test/b.wav", not_found_response()),
        ]);
        let mut app = app_navigating(
            "<video id=\"v\" src=\"http://media.test/a.wav\"></video>",
            mock,
            None,
        );
        app.tick_scripts_at(0);
        eval_app(
            &mut app,
            "document.getElementById('v').src = 'http://media.test/b.wav';",
        );
        app.tick_scripts_at(0);
        assert_eq!(
            captured
                .lock()
                .expect("the recorder mutex is not poisoned")
                .len(),
            2,
            "the changed source rides a re-drive (the D167 re-set reloads)"
        );
    }

    #[test]
    fn should_redrive_an_identical_source_after_a_settled_load() {
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"></video>",
            data_url_wav()
        ));
        app.tick_scripts_at(0);
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').duration"),
            ScriptValue::Number(1.0),
            "the first drive settles (the metadata feeds)"
        );
        // The identical re-set reloads (the D167 shape — the posture
        // returns to the loading gate); the settled record rides the
        // re-drive.
        eval_app(
            &mut app,
            "var v = document.getElementById('v'); v.src = v.src;",
        );
        assert_eq!(
            eval_app(
                &mut app,
                "Number.isNaN(document.getElementById('v').duration)"
            ),
            ScriptValue::Boolean(true),
            "the re-set returns the element to the loading gate (the \
             duration unknown)"
        );
        app.tick_scripts_at(0);
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').duration"),
            ScriptValue::Number(1.0),
            "the settled record's identical source rides the re-drive (the \
             D167 re-set reloads — the browser shape)"
        );
    }

    // --- The captions host fetch (leg 180 — the D188 slice) --------------
    //
    // The track fetch pass rides the tick's media host wiring: every
    // paired track with a present source drives through the D170 loader
    // + the D186 parser, and the cue store pairs the cues with the media
    // element through the element-map identity token (the D189 reshape —
    // the D188 which-th token gave way to the display leg's identity
    // space). Orphan tracks ride the recorded ignore posture; the
    // fetch-once gate stops the re-fetch.

    /// A minimal WebVTT fixture (the D186 fixture shape — hand-built,
    /// FS-free): two cues with known timings + text.
    fn sample_vtt() -> String {
        "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHello captions\n\n\
         00:00:01.500 --> 00:00:02.000\nSecond cue\n"
            .to_owned()
    }

    #[test]
    fn should_fetch_and_pair_track_cues_through_the_tick() {
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"><track id=\"t\" src=\"data:text/vtt;base64,{}\"></track></video>",
            data_url_wav(),
            base64_of(sample_vtt().as_bytes())
        ));
        app.tick_scripts_at(0);
        // The D189 pairing token: the media element's element-map id
        // (the identity space the display leg pairs against — the realm
        // rides the same map the display read rides).
        let video_id = {
            let script = app.script.as_mut().expect("the realm rides");
            script
                .media_display_states()
                .expect("the display states read")[0]
                .id
        };
        let records = app.media_host.track_cue_records();
        assert_eq!(
            records.len(),
            1,
            "the track's tree-order index claims the store slot"
        );
        let record = records[0].as_ref().expect("the paired track fetched");
        assert_eq!(
            record.media_id, video_id,
            "the cue record pairs with the media element's element-map id \
             (the D189 token — the display leg's identity space)"
        );
        assert_eq!(record.cues.len(), 2);
        assert_eq!(record.cues[0].text, "Hello captions");
        assert_eq!(record.cues[0].start, 0.0);
        assert_eq!(record.cues[0].end, 1.0);
        assert_eq!(record.cues[1].text, "Second cue");
    }

    #[test]
    fn should_feed_the_track_ready_state_after_a_successful_fetch() {
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"><track id=\"t\" src=\"data:text/vtt;base64,{}\"></track></video>",
            data_url_wav(),
            base64_of(sample_vtt().as_bytes())
        ));
        app.tick_scripts_at(0);
        assert_eq!(
            eval_app(&mut app, "document.getElementById('t').track.readyState"),
            ScriptValue::Number(2.0),
            "the successful captions fetch feeds the TextTrack ready state \
             LOADED (2) through the D190 host-feed seam"
        );
    }

    #[test]
    fn should_feed_the_fetched_cue_list_into_the_realm_track() {
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"><track id=\"t\" src=\"data:text/vtt;base64,{}\"></track></video>",
            data_url_wav(),
            base64_of(sample_vtt().as_bytes())
        ));
        app.tick_scripts_at(0);
        assert_eq!(
            eval_app(&mut app, "document.getElementById('t').track.cues.length"),
            ScriptValue::Number(2.0),
            "the successful captions fetch feeds the parsed cue list into \
             the realm's TextTrack surface (the D191 host-feed seam)"
        );
        assert_eq!(
            eval_app(
                &mut app,
                "document.getElementById('t').track.cues.item(0).text"
            ),
            ScriptValue::String("Hello captions".to_owned()),
            "the cue text crosses the realm boundary verbatim (the D186 \
             parser's payload rides)"
        );
    }

    #[test]
    fn should_feed_the_cue_list_even_when_the_store_pairing_skips() {
        // The D190 posture extends: the realm surface observes the fetch
        // outcome independently of the D189 store pairing — the
        // uncommitted realm-created media ancestor carries no
        // element-map id, the store skips the record honestly, and the
        // realm's cue list still rides (the feed is keyed by the track's
        // tree-order index, not the display pairing).
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"></video>\
             <div id=\"d\"><track id=\"t\" src=\"data:text/vtt;base64,{}\"></track></div>",
            data_url_wav(),
            base64_of(sample_vtt().as_bytes())
        ));
        eval_app(
            &mut app,
            "var built = document.createElement('video'); \
             var t = document.getElementById('t'); \
             built.appendChild(t); \
             document.body.appendChild(built);",
        );
        app.tick_scripts_at(0);
        assert!(
            app.media_host.track_cue_records().is_empty(),
            "the store pairing skips (the uncommitted realm-created shape — \
             the D189 posture)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('t').track.cues.length"),
            ScriptValue::Number(2.0),
            "the realm's cue list rides regardless — the feed is keyed by \
             the track's tree-order index, independent of the display \
             pairing (the D190 ready-state posture extends)"
        );
    }

    #[test]
    fn should_feed_the_track_ready_state_after_a_failed_fetch() {
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"><track id=\"t\" src=\"data:text/vtt;base64,{}\"></track></video>",
            data_url_wav(),
            base64_of(b"just some text without any timing line\n")
        ));
        app.tick_scripts_at(0);
        assert_eq!(
            eval_app(&mut app, "document.getElementById('t').track.readyState"),
            ScriptValue::Number(3.0),
            "the failed captions fetch feeds the TextTrack ready state \
             ERROR (3) — the report-and-continue posture (the D26 shape)"
        );
    }

    #[test]
    fn should_key_multiple_tracks_by_their_tree_order_indices() {
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"><track id=\"t1\" src=\"data:text/vtt;base64,{}\"></track>\
             <track id=\"t2\" src=\"data:text/vtt;base64,{}\"></track></video>",
            data_url_wav(),
            base64_of(b"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nFirst track\n"),
            base64_of(b"WEBVTT\n\n00:00:02.000 --> 00:00:03.000\nSecond track\n")
        ));
        app.tick_scripts_at(0);
        let video_id = {
            let script = app.script.as_mut().expect("the realm rides");
            script
                .media_display_states()
                .expect("the display states read")[0]
                .id
        };
        let records = app.media_host.track_cue_records();
        assert_eq!(records.len(), 2, "each track claims its own slot");
        let first = records[0].as_ref().expect("track 0 fetched");
        let second = records[1].as_ref().expect("track 1 fetched");
        assert_eq!(first.media_id, video_id);
        assert_eq!(
            second.media_id, video_id,
            "both tracks pair with the same media element (the slots ride \
             the track order — the pairing token the element id)"
        );
        assert_eq!(first.cues[0].text, "First track");
        assert_eq!(second.cues[0].text, "Second track");
    }

    #[test]
    fn should_ignore_orphan_tracks_without_a_media_ancestor() {
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"></video>\
             <div id=\"d\"><track id=\"t\" src=\"data:text/vtt;base64,{}\"></track></div>",
            data_url_wav(),
            base64_of(sample_vtt().as_bytes())
        ));
        app.tick_scripts_at(0);
        assert!(
            app.media_host.track_cue_records().is_empty(),
            "an orphan track rides the recorded ignore posture (the D187 \
             shape — the host leg never rides a fabricated pairing)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').duration"),
            ScriptValue::Number(1.0),
            "the media load is unaffected by the orphan track"
        );
    }

    #[test]
    fn should_not_refetch_the_same_track_source_across_ticks() {
        let (mock, captured) = NavMock::new_raw(&[(
            "http://media.test/caps.vtt",
            http_response(sample_vtt().as_str()),
        )]);
        let mut app = app_navigating(
            &format!(
                "<video id=\"v\" src=\"{}\"><track src=\"http://media.test/caps.vtt\"></track></video>",
                data_url_wav()
            ),
            mock,
            None,
        );
        app.tick_scripts_at(0);
        app.tick_scripts_at(0);
        assert_eq!(
            captured
                .lock()
                .expect("the recorder mutex is not poisoned")
                .len(),
            1,
            "the fetch-once gate stops the re-fetch (the identical source \
             never re-drives — the D173 gate's sibling shape)"
        );
        assert_eq!(
            app.media_host.track_cue_records()[0]
                .as_ref()
                .expect("the track fetched")
                .cues
                .len(),
            2,
            "the cues ride the store after the first fetch"
        );
    }

    #[test]
    fn should_fire_cuechange_through_the_tick_when_the_active_set_changes() {
        // The D192 end-to-end shape: the first tick feeds the cues + the
        // silent baseline + starts playback (autoplay at the metadata
        // seam); the second tick's clock pass advances past the first
        // cue window's end — the cue-event pass observes the changed
        // active set and `cuechange` fires at the track element (the WPT
        // TimeMarchesOn posture — the D57/D61 model).
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\" autoplay><track id=\"t\" src=\"data:text/vtt;base64,{}\"></track></video>",
            data_url_wav(),
            base64_of(sample_vtt().as_bytes())
        ));
        eval_app(
            &mut app,
            "window.__fired = 0; window.__target_ok = false; \
             document.getElementById('t').addEventListener('cuechange', function (event) { \
                 window.__fired += 1; \
                 window.__target_ok = event.target === document.getElementById('t'); });",
        );
        app.tick_scripts_at(0);
        assert_eq!(
            eval_app(&mut app, "window.__fired"),
            ScriptValue::Number(0.0),
            "the feed tick stays silent — the baseline silence rides the \
             feed seam (the WPT `no-cuechange-before-play` posture)"
        );
        // The second tick: the clock pass advances the playing element
        // past the first cue window's end (the 1.0 s position rides the
        // ended seam — the half-open window drops the first cue) — the
        // active set changes and the event fires.
        app.tick_scripts_at(1200);
        assert_eq!(
            eval_app(&mut app, "window.__fired"),
            ScriptValue::Number(1.0),
            "the changed active set fires exactly one `cuechange` through \
             the tick (the D192 cue-event pass)"
        );
        assert_eq!(
            eval_app(&mut app, "window.__target_ok"),
            ScriptValue::Boolean(true),
            "the event's target is the track element (the WPT auto-dispatch \
             shape — the chrono test reads `event.target.track`)"
        );
    }

    #[test]
    fn should_not_fire_cuechange_before_playback() {
        // The WPT `no-cuechange-before-play` posture: the paused element
        // never advances, the position stays at the feed-time baseline,
        // and the cue-event pass stays silent across the elapsed ticks.
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"><track id=\"t\" src=\"data:text/vtt;base64,{}\"></track></video>",
            data_url_wav(),
            base64_of(sample_vtt().as_bytes())
        ));
        eval_app(
            &mut app,
            "window.__fired = 0; \
             document.getElementById('t').addEventListener('cuechange', function () { \
                 window.__fired += 1; });",
        );
        app.tick_scripts_at(0);
        app.tick_scripts_at(500);
        app.tick_scripts_at(1000);
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').paused"),
            ScriptValue::Boolean(true),
            "the element rides paused (no autoplay) across the ticks"
        );
        assert_eq!(
            eval_app(&mut app, "window.__fired"),
            ScriptValue::Number(0.0),
            "the paused posture never fires `cuechange` — the baseline \
             silence + the unadvanced position (the WPT shape)"
        );
    }

    #[test]
    fn should_resolve_relative_track_sources_against_document_base() {
        let (mock, captured) = NavMock::new_raw(&[(
            "http://media.test/pages/caps.vtt",
            http_response(sample_vtt().as_str()),
        )]);
        let mut app = app_navigating(
            &format!(
                "<video id=\"v\" src=\"{}\"><track src=\"caps.vtt\"></track></video>",
                data_url_wav()
            ),
            mock,
            Some(Url::parse("http://media.test/pages/index.html").expect("base parses")),
        );
        app.tick_scripts_at(0);
        let urls: Vec<String> = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .iter()
            .map(|entry| entry.0.clone())
            .collect();
        assert_eq!(
            urls,
            vec!["http://media.test/pages/caps.vtt".to_owned()],
            "the relative track source resolves against the document base \
             (the D170 loader's resolution rides the fetch)"
        );
        assert_eq!(
            app.media_host.track_cue_records()[0]
                .as_ref()
                .expect("the track fetched")
                .cues
                .len(),
            2
        );
    }

    #[test]
    fn should_report_and_skip_an_unparseable_track_source() {
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"><track src=\"data:text/vtt;base64,{}\"></track></video>",
            data_url_wav(),
            base64_of(b"just some text without any timing line\n")
        ));
        app.tick_scripts_at(0);
        assert!(
            app.media_host.track_cue_records().is_empty(),
            "the parse failure leaves the store empty for the track (the \
             report-and-continue posture — the D26 shape; the gate stays \
             claimed so the identical source never re-drives)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').duration"),
            ScriptValue::Number(1.0),
            "the media load settles unaffected (the track failure never \
             touches the element's drive)"
        );
    }

    // --- The captions cue display (leg 181 — the D189 slice) --------------
    //
    // The display seat rides the repaint: the cue store's records pair
    // with the realm display states through the media element's
    // element-map id (the D189 token); the first track (tree order) with
    // an active cue at the element's position rides per media element
    // (the v0 selection shape); the active cue's text paints over the
    // `<video>` box's area (the D158 band-glyph surface at scale 2 —
    // the D177 design set: the bottom-centered line stack above the
    // controls bar). The geometry pins ride the same 300x150 video box
    // at the origin (the D177/D178 design set).

    #[test]
    fn should_skip_storing_a_track_whose_media_ancestor_carries_no_element_map_id() {
        // The uncommitted realm-created shape (the D189 seam's `None`
        // band): a script-built media ancestor carries no element-map id
        // until the next D83 snapshot commit — the fetch pass skips the
        // store honestly (the gate stays claimed — the D173
        // failed-record posture extends; a realm restart re-drives).
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"></video>\
             <div id=\"d\"><track id=\"t\" src=\"data:text/vtt;base64,{}\"></track></div>",
            data_url_wav(),
            base64_of(sample_vtt().as_bytes())
        ));
        eval_app(
            &mut app,
            "var built = document.createElement('video'); \
             var t = document.getElementById('t'); \
             built.appendChild(t); \
             document.body.appendChild(built);",
        );
        app.tick_scripts_at(0);
        assert!(
            app.media_host.track_cue_records().is_empty(),
            "the track's media ancestor carries no element-map id (the \
             uncommitted realm-created shape) — the store skips the record \
             honestly (the gate stays claimed)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').duration"),
            ScriptValue::Number(1.0),
            "the media load settles unaffected (the skipped pairing never \
             touches the element's drive)"
        );
    }

    #[test]
    fn should_paint_the_active_caption_over_the_video_area() {
        // The D189 end-to-end shape: the tick drives the load + the
        // track fetch (the D188 store) + the autoplay; the clock
        // advances into the cue window; the repaint pairs the record
        // with the display state through the element-map id and paints
        // the active cue over the video area. The geometry: "Hello
        // captions" — 14 chars at scale 2 (the advance 8 — the
        // trailing gap rides, the D158 pen shape): line width 14x8 =
        // 112; centered x = (300-112)/2 = 94; the line's top y = 122
        // (the area's bottom) - 4 (margin) - 10 (glyph height) = 108.
        // 'H' row 0 = 5 (the left + right columns): pixel(94, 108)
        // rides the left column.
        let mut app = app_over(&format!(
            "<video controls autoplay src=\"{}\"><track src=\"data:text/vtt;base64,{}\"></track></video>",
            data_url_wav(),
            base64_of(sample_vtt().as_bytes())
        ));
        app.tick_scripts_at(0);
        app.tick_scripts_at(500);
        app.repaint();
        let white = Color::new(255, 255, 255, 255);
        let black = Color::new(0, 0, 0, 255);
        assert_eq!(
            app.framebuffer.pixel(94, 108),
            Some(white),
            "the active cue's first glyph rides the video area (the \
             bottom-centered line stack — the D189 design set)"
        );
        assert_eq!(
            app.framebuffer.pixel(250, 108),
            Some(black),
            "past the caption's right edge the video area stays black"
        );
    }

    #[test]
    fn should_leave_the_caption_off_past_its_cue_window() {
        // The end-exclusive window shape: the cue [0.0, 1.0) leaves its
        // caption at t = 1.0 (the ended posture's clamped position —
        // the record's half-open shape rides).
        let mut app = app_over(&format!(
            "<video controls autoplay src=\"{}\"><track src=\"data:text/vtt;base64,{}\"></track></video>",
            data_url_wav(),
            base64_of(sample_vtt().as_bytes())
        ));
        app.tick_scripts_at(0);
        app.tick_scripts_at(1000);
        app.repaint();
        let black = Color::new(0, 0, 0, 255);
        assert_eq!(
            app.framebuffer.pixel(94, 108),
            Some(black),
            "the cue's window is half-open ([start, end)) — at the end \
             boundary the caption leaves the frame"
        );
    }

    #[test]
    fn should_paint_the_first_track_with_an_active_cue_at_the_position() {
        // The v0 selection shape: the first track (tree order) with an
        // active cue at the element's position rides per media element.
        // At t = 0.25 track 1's cue [0, 0.5) is active ("First" — 5
        // chars: line width 5x8 = 40; centered x = (300-40)/2 = 130 —
        // 'F' row 0 = 7, the left column rides x 130); at t = 0.75 it
        // leaves its window and track 2's cue [0.5, 1.0) rides ("Second"
        // — 6 chars: line width 6x8 = 48; centered x = (300-48)/2 =
        // 126 — 'S' row 0 = 6, the center column rides x 128..130).
        let mut app = app_over(&format!(
            "<video controls autoplay src=\"{}\">\
             <track src=\"data:text/vtt;base64,{}\"></track>\
             <track src=\"data:text/vtt;base64,{}\"></track></video>",
            data_url_wav(),
            base64_of(b"WEBVTT\n\n00:00:00.000 --> 00:00:00.500\nFirst\n"),
            base64_of(b"WEBVTT\n\n00:00:00.500 --> 00:00:01.000\nSecond\n")
        ));
        app.tick_scripts_at(0);
        app.tick_scripts_at(250);
        app.repaint();
        let white = Color::new(255, 255, 255, 255);
        let black = Color::new(0, 0, 0, 255);
        assert_eq!(
            app.framebuffer.pixel(130, 108),
            Some(white),
            "the first track's active cue rides (the 'F' left column at \
             x 130)"
        );
        assert_eq!(
            app.framebuffer.pixel(128, 108),
            Some(black),
            "the pixels before the first track's text stay black (the \
             second track never rides while the first is active)"
        );
        app.tick_scripts_at(500);
        app.repaint();
        assert_eq!(
            app.framebuffer.pixel(129, 108),
            Some(white),
            "the first track leaves its cue window — the second track's \
             active cue rides (the 'S' center column at x 129)"
        );
    }

    // --- The media interaction pins (leg 170 — the D178 slice) ----------
    //
    // The controls' hit rides the media chrome over the page region: the
    // button-zone click toggles play/pause, the track click seeks (the
    // realm's duration gates), and the playback cadence re-arms the loop
    // + repaints while an element plays. The geometry rides the D177
    // design set (the 300x150 video box at the origin — the bar's bottom
    // 28 px, the zone [4, 24) x [122, 150), the track [28, 204) x
    // [133, 139) at the 11-character time text).

    #[test]
    fn should_toggle_playback_when_the_button_zone_is_clicked() {
        let mut app = app_over(&format!(
            "<video id=\"v\" controls src=\"{}\"></video>",
            data_url_wav()
        ));
        eval_app(
            &mut app,
            "window.__got = ''; var v = document.getElementById('v'); \
             v.addEventListener('play', function () { window.__got += 'play'; });",
        );
        app.tick_scripts_at(0);
        // The button zone: [4, 24) x [122, 150) — the click rides the
        // D178 toggle seam (the realm drives the posture + the events
        // drain); the repaint rides the live state (the pause glyph).
        app.cursor = Some(PhysicalPosition::new(10.0, 130.0));
        app.apply_click();
        assert_eq!(
            eval_app(&mut app, "window.__got"),
            ScriptValue::String("play".to_owned()),
            "the button-zone click toggles playback (the D178 seam)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').paused"),
            ScriptValue::Boolean(false),
            "the element plays after the toggle"
        );
        let white = Color::new(255, 255, 255, 255);
        assert_eq!(
            app.framebuffer.pixel(10, 130),
            Some(white),
            "the pause glyph rides the frame after the toggle (the repaint \
             rides the live state)"
        );
    }

    #[test]
    fn should_seek_when_the_track_is_clicked() {
        let mut app = app_over(&format!(
            "<video id=\"v\" controls src=\"{}\"></video>",
            data_url_wav()
        ));
        eval_app(
            &mut app,
            "window.__got = ''; document.getElementById('v').addEventListener('seeked', \
             function () { window.__got += 'seeked'; });",
        );
        app.tick_scripts_at(0);
        // The track's midpoint (116, 135): the 176 px track's half
        // fraction maps onto the 1.0s duration (the D178 seek seam).
        app.cursor = Some(PhysicalPosition::new(116.0, 135.0));
        app.apply_click();
        assert_eq!(
            eval_app(&mut app, "window.__got"),
            ScriptValue::String("seeked".to_owned()),
            "the track click rides the D178 seek seam"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').currentTime"),
            ScriptValue::Number(0.5),
            "the fraction of the track maps onto the duration (0.5 of 1.0s)"
        );
    }

    #[test]
    fn should_toggle_playback_when_the_video_area_is_clicked() {
        // The D183 refinement (the D178 recorded map's first seat): the
        // video area — the `<video>` box's rows above the controls bar —
        // rides the click-to-toggle shape (the browser's click-a-video
        // posture). The click consumes (the D177 paint posture — the
        // chrome owns the box), the realm drives the posture, and the
        // repaint rides the live state (the play glyph swaps to pause).
        let mut app = app_over(&format!(
            "<video id=\"v\" controls src=\"{}\"></video>",
            data_url_wav()
        ));
        eval_app(
            &mut app,
            "window.__got = ''; var v = document.getElementById('v'); \
             v.addEventListener('play', function () { window.__got += 'play'; });",
        );
        app.tick_scripts_at(0);
        // The video area: the box's rows above the bar (y < 122) —
        // (150, 60) rides the area's middle.
        app.cursor = Some(PhysicalPosition::new(150.0, 60.0));
        app.apply_click();
        assert_eq!(
            eval_app(&mut app, "window.__got"),
            ScriptValue::String("play".to_owned()),
            "the video-area click toggles playback (the D183 refinement)"
        );
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').paused"),
            ScriptValue::Boolean(false),
            "the element plays after the video-area toggle"
        );
        let white = Color::new(255, 255, 255, 255);
        assert_eq!(
            app.framebuffer.pixel(10, 130),
            Some(white),
            "the pause glyph rides the frame after the video-area toggle (the \
             repaint rides the live state)"
        );
    }

    #[test]
    fn should_leave_an_audio_box_click_on_the_button_zone_path() {
        // The D183 refinement's scope boundary: the video-area
        // click-to-toggle rides the `<video>` box only (the audio box IS
        // the bar — no area above it). An `<audio controls>` box's click
        // rides the existing button-zone/track path; the area shape never
        // fires.
        let mut app = app_over(&format!(
            "<audio id=\"a\" controls src=\"{}\"></audio>",
            data_url_wav()
        ));
        app.tick_scripts_at(0);
        // The audio box is the 300x28 bar at the origin — a click at
        // (150, 14) rides the bar's middle (between the zone and the
        // track's end — the gap rides inert, the D178 v0 posture).
        app.cursor = Some(PhysicalPosition::new(150.0, 14.0));
        app.apply_click();
        assert_eq!(
            eval_app(&mut app, "document.getElementById('a').paused"),
            ScriptValue::Boolean(true),
            "the audio box's gap click rides no posture change (the area \
             shape is video-only)"
        );
    }

    #[test]
    fn should_pause_when_a_playing_elements_video_area_is_clicked() {
        // The D183 refinement's pause half: the click-to-toggle shape
        // rides both directions — a second video-area click on a playing
        // element pauses it (the realm's toggle_play shape).
        let mut app = app_over(&format!(
            "<video id=\"v\" controls autoplay src=\"{}\"></video>",
            data_url_wav()
        ));
        app.tick_scripts_at(0);
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').paused"),
            ScriptValue::Boolean(false),
            "the autoplay feed starts the element playing"
        );
        // The video area: (150, 60) rides the box's rows above the bar.
        app.cursor = Some(PhysicalPosition::new(150.0, 60.0));
        app.apply_click();
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').paused"),
            ScriptValue::Boolean(true),
            "the video-area click on a playing element pauses it"
        );
    }

    #[test]
    fn should_leave_a_video_area_click_on_the_normal_path_without_controls() {
        // The D183 refinement's controls gate: the click-to-toggle shape
        // rides the controls posture only (the D177 paint posture — the
        // chrome owns the box). A `<video>` without `controls` carries no
        // controls box, so a video-area click rides the normal page path
        // (no posture change).
        let mut app = app_over(&format!(
            "<video id=\"v\" src=\"{}\"></video>",
            data_url_wav()
        ));
        app.tick_scripts_at(0);
        app.cursor = Some(PhysicalPosition::new(150.0, 60.0));
        app.apply_click();
        assert_eq!(
            eval_app(&mut app, "document.getElementById('v').paused"),
            ScriptValue::Boolean(true),
            "a controls-less video's area click rides no posture change"
        );
    }

    #[test]
    fn should_rearm_the_cadence_and_repaint_while_an_element_plays() {
        // The D178 playback cadence: the autoplay feed arms the host
        // flag + repaints the frame; the wake re-arms at the interval;
        // the second tick advances the clock + repaints — the progress
        // fill reaches the advanced position between repaints.
        let mut app = app_over(&format!(
            "<video controls autoplay src=\"{}\"></video>",
            data_url_wav()
        ));
        app.tick_scripts_at(0);
        assert!(
            app.media_host.playing,
            "the autoplay feed's play posture arms the cadence flag"
        );
        assert!(
            app.next_wake().is_some(),
            "the cadence re-arms the loop (the playing element rides a wake)"
        );
        let track = Color::new(100, 100, 100, 255);
        let white = Color::new(255, 255, 255, 255);
        assert_eq!(
            app.framebuffer.pixel(100, 135),
            Some(track),
            "the zero-position frame rides the bare track"
        );
        // The 500ms delta advances the one-second clock to the half —
        // the fill's 88 px reach the midpoint pixel.
        app.tick_scripts_at(500);
        assert_eq!(
            app.framebuffer.pixel(100, 135),
            Some(white),
            "the progress fill reaches the midpoint at the half-second (the \
             cadence repaint rides the advanced position)"
        );
    }

    #[test]
    fn should_repaint_the_transition_frame_when_playback_ends() {
        // The cadence's transition shape: the tick that ends the
        // element (was-playing) still repaints — the frame rides the
        // ended posture (the play glyph's empty row-0 taper vs the
        // pause glyph's full bar).
        let mut app = app_over(&format!(
            "<video controls autoplay src=\"{}\"></video>",
            data_url_wav()
        ));
        let white = Color::new(255, 255, 255, 255);
        let bar = Color::new(40, 40, 40, 255);
        app.tick_scripts_at(0);
        assert_eq!(
            app.framebuffer.pixel(10, 130),
            Some(white),
            "the playing frame rides the pause glyph's bar"
        );
        app.tick_scripts_at(1000);
        assert!(
            !app.media_host.playing,
            "the ended posture clears the cadence flag"
        );
        assert_eq!(
            app.framebuffer.pixel(10, 130),
            Some(bar),
            "the ended frame rides the play glyph (the row-0 taper empties \
             — the transition repaint rides the ended posture)"
        );
    }

    // ----------------------------------------------------------------
    // The agent control surface pins (leg 167 — the charter P1 control
    // plane, D49): the dispatch execution over the window state + the
    // MCP router vectors. The pure pins (tool vocabulary, argument
    // gates, envelopes) ride `control.rs`'s own test module.
    // ----------------------------------------------------------------

    #[test]
    fn should_navigate_when_the_control_plane_drives_navigate() {
        let (mock, captured) =
            NavMock::new(&[("https://control.example/page", "<title>Ctl</title>page")]);
        let mut app = app_navigating("<title>Start</title>start", mock, None);
        let result = dispatch_command(
            &mut app,
            ControlCommand::Navigate {
                url: "https://control.example/page".to_owned(),
            },
        )
        .expect("the navigate dispatch succeeds");
        assert_eq!(
            result.get("url"),
            Some(&Json::String("https://control.example/page".to_owned()))
        );
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string),
            Some("https://control.example/page".to_owned())
        );
        let saw_fetch = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .iter()
            .any(|(url, ..)| url == "https://control.example/page");
        assert!(saw_fetch, "the mock must see the navigation fetch");
    }

    #[test]
    fn should_fail_closed_when_the_window_has_no_navigation_surface() {
        let mut app = app_over("<title>Start</title>start");
        app.navigation = None;
        let err = dispatch_command(
            &mut app,
            ControlCommand::Navigate {
                url: "https://control.example/".to_owned(),
            },
        )
        .expect_err("the navigate gate fails closed");
        assert!(err.contains("no navigation surface"), "got {err:?}");
    }

    #[test]
    fn should_evaluate_when_the_control_plane_drives_evaluate() {
        let mut app = app_over("<title>Eval</title>eval");
        let result = dispatch_command(
            &mut app,
            ControlCommand::Evaluate {
                script: "1+1".to_owned(),
            },
        )
        .expect("the evaluate dispatch succeeds");
        assert_eq!(result.get("result"), Some(&Json::Number(2.0)));
    }

    #[test]
    fn should_fail_closed_when_evaluate_has_no_realm() {
        let mut app = app_over("<title>Eval</title>eval");
        app.script = None;
        let err = dispatch_command(
            &mut app,
            ControlCommand::Evaluate {
                script: "1+1".to_owned(),
            },
        )
        .expect_err("the realm gate fails closed");
        assert!(err.contains("no script surface"), "got {err:?}");
    }

    #[test]
    fn should_read_the_state_when_the_control_plane_drives_state() {
        let (mock, _captured) = NavMock::new(&[]);
        let base = Url::parse("https://control.example/page").expect("the base parses");
        let mut app = app_navigating("<title>Ctl</title>body", mock, Some(base));
        let result =
            dispatch_command(&mut app, ControlCommand::State).expect("the state dispatch succeeds");
        assert_eq!(
            result.get("url"),
            Some(&Json::String("https://control.example/page".to_owned()))
        );
        assert_eq!(result.get("title"), Some(&Json::String("Ctl".to_owned())));
        assert_eq!(result.get("tabs"), Some(&Json::Number(1.0)));
        assert_eq!(result.get("active_tab"), Some(&Json::Number(0.0)));
    }

    // The DOM capture pins (leg 172 — D180): the `dom` tool rides the
    // app's presented document tree (the D83 snapshot keeps it
    // realm-fresh across script mutations).

    #[test]
    fn should_capture_the_dom_when_the_control_plane_drives_dom() {
        let mut app = app_over("<title>Dom</title>hello <b>world</b>");
        let result =
            dispatch_command(&mut app, ControlCommand::Dom).expect("the dom dispatch succeeds");
        assert_eq!(
            result.get("html"),
            Some(&Json::String(
                "<title>Dom</title>hello <b>world</b>".to_owned()
            ))
        );
    }

    #[test]
    fn should_fail_closed_when_dom_capture_has_no_document() {
        let mut app = app_over("<title>Dom</title>hello");
        app.page = None;
        let err = dispatch_command(&mut app, ControlCommand::Dom)
            .expect_err("the document gate fails closed");
        assert!(err.contains("no document"), "got {err:?}");
    }

    #[test]
    fn should_capture_the_live_dom_when_the_realm_mutates() {
        let mut app = app_over("<title>Dom</title>hello");
        {
            let engine = app.script.as_mut().expect("the realm rides");
            engine
                .evaluate("document.body.appendChild(document.createElement('p'))")
                .expect("the mutation evaluates");
        }
        // The D83 sync step (the tick rides it): the realm's mutated tree
        // mirrors back into the presented document before the capture.
        app.sync_realm_to_page();
        let result =
            dispatch_command(&mut app, ControlCommand::Dom).expect("the dom dispatch succeeds");
        let html = result
            .get("html")
            .and_then(Json::as_str)
            .expect("the html rides");
        assert!(html.contains("<p></p>"), "the mutation must ride: {html}");
    }

    // The screenshot capture pins (leg 173 — D181): the `screenshot`
    // tool rides the app's presented framebuffer (the CPU-side pixel
    // buffer the windowed pipeline rasterizes into — the wgpu renderer
    // uploads it; no GPU readback rides).

    #[test]
    fn should_capture_the_screenshot_when_the_control_plane_drives_screenshot() {
        let mut app = app_over("<title>Shot</title>hello");
        let result =
            dispatch_command(&mut app, ControlCommand::Screenshot).expect("the capture succeeds");
        // The PNG signature's base64 shape rides (the `iVBORw0KGgo…`
        // prefix — the encoder is deterministic, so the shape is fixed).
        let png = result
            .get("png")
            .and_then(Json::as_str)
            .expect("the png rides");
        assert!(
            png.starts_with("iVBORw0KGgo"),
            "the PNG shape rides: {:.20}…",
            png
        );
        assert_eq!(
            result.get("width"),
            Some(&Json::Number(f64::from(SAMPLE_WIDTH)))
        );
        assert_eq!(
            result.get("height"),
            Some(&Json::Number(f64::from(SAMPLE_HEIGHT)))
        );
        // The encoder is deterministic: an identical framebuffer
        // encodes to identical bytes.
        let again =
            dispatch_command(&mut app, ControlCommand::Screenshot).expect("the capture succeeds");
        assert_eq!(
            again.get("png"),
            result.get("png"),
            "the capture is deterministic"
        );
    }

    #[test]
    fn should_capture_the_live_framebuffer_when_the_window_repaints() {
        let mut app = app_over("<title>Shot</title>hello");
        let before =
            dispatch_command(&mut app, ControlCommand::Screenshot).expect("the capture succeeds");
        // A repaint changes the presented pixels: the capture rides the
        // live buffer, not a stale copy. The sample page's raster rides
        // the white background, so the repaint rides a distinct color
        // (the D179 ink-pin shape).
        app.framebuffer.clear(Color::BLACK);
        let after =
            dispatch_command(&mut app, ControlCommand::Screenshot).expect("the capture succeeds");
        assert_ne!(
            after.get("png"),
            before.get("png"),
            "the live frame rides the capture"
        );
    }

    #[test]
    fn should_open_a_tab_when_the_control_plane_drives_new_tab() {
        let mut app = app_over("<title>Start</title>start");
        let result = dispatch_command(&mut app, ControlCommand::NewTab)
            .expect("the new-tab dispatch succeeds");
        assert_eq!(result.get("tabs"), Some(&Json::Number(2.0)));
        assert_eq!(result.get("active_tab"), Some(&Json::Number(1.0)));
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active_tab, 1);
    }

    #[test]
    fn should_fail_closed_when_close_tab_index_is_out_of_range() {
        let mut app = app_over("<title>Start</title>start");
        let err = dispatch_command(&mut app, ControlCommand::CloseTab { index: 5 })
            .expect_err("the range gate fails closed");
        assert!(err.contains("out of range"), "got {err:?}");
        assert_eq!(app.tabs.len(), 1, "the strip stays put");
    }

    #[test]
    fn should_close_a_tab_when_the_control_plane_drives_close_tab() {
        let mut app = app_over("<title>Start</title>start");
        app.new_tab();
        assert_eq!(app.tabs.len(), 2);
        let result = dispatch_command(&mut app, ControlCommand::CloseTab { index: 1 })
            .expect("the close dispatch succeeds");
        assert_eq!(result.get("tabs"), Some(&Json::Number(1.0)));
        assert_eq!(result.get("active_tab"), Some(&Json::Number(0.0)));
    }

    #[test]
    fn should_switch_a_tab_when_the_control_plane_drives_switch_tab() {
        let mut app = app_over("<title>Start</title>start");
        app.new_tab();
        assert_eq!(app.active_tab, 1);
        let result = dispatch_command(&mut app, ControlCommand::SwitchTab { index: 0 })
            .expect("the switch dispatch succeeds");
        assert_eq!(result.get("tabs"), Some(&Json::Number(2.0)));
        assert_eq!(result.get("active_tab"), Some(&Json::Number(0.0)));
        assert_eq!(app.active_tab, 0);
    }

    #[test]
    fn should_list_tabs_when_the_control_plane_drives_list_tabs() {
        let mut app = app_over("<title>Start</title>start");
        let result = dispatch_command(&mut app, ControlCommand::ListTabs)
            .expect("the list dispatch succeeds");
        let labels = result
            .get("tabs")
            .and_then(Json::as_array)
            .expect("labels ride");
        assert_eq!(labels.len(), 1);
        assert_eq!(result.get("active_tab"), Some(&Json::Number(0.0)));
    }

    #[test]
    fn should_initialize_when_the_mcp_message_ride() {
        let mut app = app_over("<title>Start</title>start");
        let message =
            Json::parse(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#).expect("parses");
        let response = handle_mcp_message(&mut app, &message).expect("a response rides");
        assert_eq!(
            response.get("jsonrpc"),
            Some(&Json::String("2.0".to_owned()))
        );
        assert_eq!(response.get("id"), Some(&Json::Number(1.0)));
        let result = response.get("result").expect("the result rides");
        assert_eq!(
            result.get("protocolVersion"),
            Some(&Json::String(MCP_PROTOCOL_VERSION.to_owned()))
        );
        assert!(result.get("capabilities").is_some());
        assert!(result.get("serverInfo").is_some());
    }

    #[test]
    fn should_ping_when_the_mcp_message_ride() {
        let mut app = app_over("<title>Start</title>start");
        let message = Json::parse(r#"{"jsonrpc":"2.0","id":"p","method":"ping"}"#).expect("parses");
        let response = handle_mcp_message(&mut app, &message).expect("a response rides");
        assert_eq!(response.get("id"), Some(&Json::String("p".to_owned())));
        assert_eq!(response.get("result"), Some(&Json::Object(Vec::new())));
    }

    #[test]
    fn should_list_tools_when_the_mcp_message_ride() {
        let mut app = app_over("<title>Start</title>start");
        let message =
            Json::parse(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).expect("parses");
        let response = handle_mcp_message(&mut app, &message).expect("a response rides");
        let tools = response
            .get("result")
            .and_then(|result| result.get("tools"))
            .and_then(Json::as_array)
            .expect("the tools ride");
        assert_eq!(tools.len(), 16, "the v3 vocabulary rides");
        // The v0 + v1 + v2 + v3 names ride (leg 171 — D179: the remaining
        // pure-glue D8 nouns — input injection + downloads +
        // preferences; leg 172 — D180: the DOM capture noun; leg 173 —
        // D181: the screenshot capture noun).
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Json::as_str))
            .collect();
        assert_eq!(
            names,
            [
                "navigate",
                "evaluate",
                "state",
                "dom",
                "screenshot",
                "new_tab",
                "close_tab",
                "switch_tab",
                "list_tabs",
                "input",
                "list_downloads",
                "delete_download",
                "clear_downloads",
                "list_preferences",
                "set_preference",
                "remove_preference",
            ]
        );
    }

    #[test]
    fn should_report_the_input_gate_when_a_bad_shape_rides_the_mcp_path() {
        // The tools/call path rides the shared input gate (the D49
        // discipline — one grammar, both surfaces): the malformed
        // shape rides the `isError` content honestly.
        let mut app = app_over("<title>Start</title>start");
        let message = Json::parse(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"input","arguments":{"type":"bogus"}}}"#,
        )
        .expect("parses");
        let response = handle_mcp_message(&mut app, &message).expect("a response rides");
        let result = response.get("result").expect("the result rides");
        assert_eq!(result.get("isError"), Some(&Json::Bool(true)));
        let content = result
            .get("content")
            .and_then(Json::as_array)
            .expect("content rides");
        let text = content[0]
            .get("text")
            .and_then(Json::as_str)
            .expect("text rides");
        assert!(
            text.contains("text, key, click"),
            "the vocabulary rides: {text}"
        );
    }

    #[test]
    fn should_call_a_tool_when_the_mcp_message_ride() {
        let (mock, _captured) = NavMock::new(&[]);
        let base = Url::parse("https://control.example/page").expect("the base parses");
        let mut app = app_navigating("<title>Ctl</title>body", mock, Some(base));
        let message = Json::parse(
            r#"{"jsonrpc":"2.0","id":"s1","method":"tools/call","params":{"name":"state"}}"#,
        )
        .expect("parses");
        let response = handle_mcp_message(&mut app, &message).expect("a response rides");
        let result = response.get("result").expect("the result rides");
        assert_eq!(result.get("isError"), Some(&Json::Bool(false)));
        let content = result
            .get("content")
            .and_then(Json::as_array)
            .expect("content rides");
        let text = content[0]
            .get("text")
            .and_then(Json::as_str)
            .expect("text rides");
        let state: Json = Json::parse(text).expect("the text is the serialized state");
        assert_eq!(
            state.get("url"),
            Some(&Json::String("https://control.example/page".to_owned()))
        );
        assert_eq!(state.get("tabs"), Some(&Json::Number(1.0)));
    }

    #[test]
    fn should_answer_an_error_when_the_tool_is_unknown() {
        let mut app = app_over("<title>Start</title>start");
        let message = Json::parse(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"bogus"}}"#,
        )
        .expect("parses");
        let response = handle_mcp_message(&mut app, &message).expect("a response rides");
        let error = response.get("error").expect("the error rides");
        assert_eq!(
            error.get("code"),
            Some(&Json::Number(JSONRPC_INVALID_PARAMS as f64))
        );
    }

    #[test]
    fn should_stay_silent_when_the_message_is_a_notification() {
        let mut app = app_over("<title>Start</title>start");
        let message = Json::parse(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .expect("parses");
        assert!(handle_mcp_message(&mut app, &message).is_none());
    }

    #[test]
    fn should_answer_invalid_request_when_the_shape_is_bad() {
        let mut app = app_over("<title>Start</title>start");
        // No method.
        let message = Json::parse(r#"{"jsonrpc":"2.0","id":4}"#).expect("parses");
        let response = handle_mcp_message(&mut app, &message).expect("a response rides");
        let error = response.get("error").expect("the error rides");
        assert_eq!(
            error.get("code"),
            Some(&Json::Number(JSONRPC_INVALID_REQUEST as f64))
        );
        // Bad version.
        let message = Json::parse(r#"{"jsonrpc":"1.0","id":5,"method":"ping"}"#).expect("parses");
        let response = handle_mcp_message(&mut app, &message).expect("a response rides");
        let error = response.get("error").expect("the error rides");
        assert_eq!(
            error.get("code"),
            Some(&Json::Number(JSONRPC_INVALID_REQUEST as f64))
        );
        // No id on an invalid shape: the id rides Null.
        let message = Json::parse(r#"{"jsonrpc":"2.0"}"#).expect("parses");
        let response = handle_mcp_message(&mut app, &message).expect("a response rides");
        assert_eq!(response.get("id"), Some(&Json::Null));
    }

    #[test]
    fn should_answer_method_not_found_when_the_method_is_unknown() {
        let mut app = app_over("<title>Start</title>start");
        let message =
            Json::parse(r#"{"jsonrpc":"2.0","id":6,"method":"bogus/method"}"#).expect("parses");
        let response = handle_mcp_message(&mut app, &message).expect("a response rides");
        let error = response.get("error").expect("the error rides");
        assert_eq!(
            error.get("code"),
            Some(&Json::Number(JSONRPC_METHOD_NOT_FOUND as f64))
        );
    }

    #[test]
    fn should_answer_an_error_result_when_the_tool_arguments_are_bad() {
        let mut app = app_over("<title>Start</title>start");
        let message = Json::parse(
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"navigate","arguments":{}}}"#,
        )
        .expect("parses");
        let response = handle_mcp_message(&mut app, &message).expect("a response rides");
        let result = response.get("result").expect("the result rides");
        assert_eq!(result.get("isError"), Some(&Json::Bool(true)));
        let content = result
            .get("content")
            .and_then(Json::as_array)
            .expect("content rides");
        let text = content[0]
            .get("text")
            .and_then(Json::as_str)
            .expect("text rides");
        assert!(text.contains("url"), "the gate message rides: {text:?}");
    }

    /// The control-transport test client: connects to the window's
    /// listener, writes one request, and pumps the loop until the
    /// response line lands (the v0 transport has no readiness
    /// notification — the bounded pump-and-read shape, the D100
    /// sibling).
    fn control_round_trip(app: &mut WindowApp, request: &str) -> Json {
        let addr = app
            .control
            .as_ref()
            .expect("the listener rides")
            .local_addr();
        let mut stream = StdTcpStream::connect(addr).expect("the connect succeeds");
        stream
            .write_all(request.as_bytes())
            .expect("the write succeeds");
        stream
            .set_nonblocking(true)
            .expect("the non-blocking set succeeds");
        let mut line = String::new();
        for _ in 0..50 {
            app.tick_control();
            let mut buf = [0u8; 512];
            match stream.read(&mut buf) {
                Ok(0) => panic!("the session ended before the response"),
                Ok(n) => {
                    line.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if line.ends_with('\n') {
                        break;
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(err) => panic!("the control read failed: {err}"),
            }
        }
        Json::parse(line.trim_end()).expect("the response is JSON")
    }

    #[test]
    fn should_accept_and_answer_when_a_client_writes_a_line() {
        let mut app = app_over("<title>Ctl</title>ctl");
        app.control = Some(ControlListener::bind(0).expect("the bind succeeds"));
        let response = control_round_trip(
            &mut app,
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n",
        );
        assert_eq!(
            response.get("jsonrpc"),
            Some(&Json::String("2.0".to_owned()))
        );
        assert_eq!(response.get("id"), Some(&Json::Number(1.0)));
        assert!(response.get("result").is_some());
    }

    #[test]
    fn should_buffer_a_partial_message_when_it_arrives_in_two_writes() {
        let mut app = app_over("<title>Ctl</title>ctl");
        app.control = Some(ControlListener::bind(0).expect("the bind succeeds"));
        let addr = app
            .control
            .as_ref()
            .expect("the listener rides")
            .local_addr();
        let mut stream = StdTcpStream::connect(addr).expect("the connect succeeds");
        // The first half rides the buffer — no frame yet.
        stream
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"met")
            .expect("the first write succeeds");
        stream
            .set_nonblocking(true)
            .expect("the non-blocking set succeeds");
        app.tick_control();
        // The rest completes the frame; the answer rides.
        stream
            .write_all(b"hod\":\"ping\"}\n")
            .expect("the second write succeeds");
        let mut line = String::new();
        for _ in 0..50 {
            app.tick_control();
            let mut buf = [0u8; 512];
            match stream.read(&mut buf) {
                Ok(n) if n > 0 => {
                    line.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if line.ends_with('\n') {
                        break;
                    }
                }
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(err) => panic!("the control read failed: {err}"),
            }
        }
        let response = Json::parse(line.trim_end()).expect("the response is JSON");
        assert_eq!(response.get("id"), Some(&Json::Number(1.0)));
        assert!(response.get("result").is_some());
    }

    // The standard MCP stdio transport pins (leg 174 — D182 — the
    // charter P1 control plane's first standard transport): the pump
    // vectors ride the shared router over a Vec writer (the injected
    // channel stands in for the reader thread — the D179
    // injection-seam shape); the tick pins carry the window wiring
    // (the retention + the close bands).

    /// Builds a transport under test + its sender (the injected-channel
    /// shape — the reader thread never rides in the pins).
    fn stdio_pair() -> (StdioTransport, mpsc::Sender<StdioFrame>) {
        let (tx, rx) = mpsc::channel();
        (StdioTransport::from_receiver(rx), tx)
    }

    /// The write band's failing writer (the pipe-gone shape).
    struct FailingWriter;

    impl std::io::Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "the pipe is gone",
            ))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn should_answer_initialize_when_the_stdio_transport_pumps() {
        let mut app = app_over("<title>Stdio</title>stdio");
        let (mut transport, tx) = stdio_pair();
        tx.send(StdioFrame::Line(
            br#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#.to_vec(),
        ))
        .expect("the frame sends");
        let mut out = Vec::new();
        assert!(!transport.pump(&mut app, &mut out), "the transport rides");
        let response =
            Json::parse(std::str::from_utf8(&out).expect("the response is utf8")).expect("json");
        assert_eq!(response.get("id"), Some(&Json::Number(1.0)));
        let result = response.get("result").expect("the result rides");
        assert_eq!(
            result.get("protocolVersion"),
            Some(&Json::String(MCP_PROTOCOL_VERSION.to_owned()))
        );
        let info = result.get("serverInfo").expect("the identity rides");
        assert_eq!(info.get("name"), Some(&Json::String("rowser".to_owned())));
    }

    #[test]
    fn should_answer_tools_list_when_the_stdio_transport_pumps() {
        let mut app = app_over("<title>Stdio</title>stdio");
        let (mut transport, tx) = stdio_pair();
        tx.send(StdioFrame::Line(
            br#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#.to_vec(),
        ))
        .expect("the frame sends");
        let mut out = Vec::new();
        assert!(!transport.pump(&mut app, &mut out));
        let response =
            Json::parse(std::str::from_utf8(&out).expect("the response is utf8")).expect("json");
        let tools = response
            .get("result")
            .and_then(|result| result.get("tools"))
            .and_then(Json::as_array)
            .expect("the tools ride");
        assert_eq!(tools.len(), 16);
    }

    #[test]
    fn should_answer_a_parse_error_when_the_stdio_line_is_malformed() {
        let mut app = app_over("<title>Stdio</title>stdio");
        let (mut transport, tx) = stdio_pair();
        tx.send(StdioFrame::Line(b"not json".to_vec()))
            .expect("the frame sends");
        tx.send(StdioFrame::Line(vec![0xff, 0xfe]))
            .expect("the frame sends");
        let mut out = Vec::new();
        assert!(!transport.pump(&mut app, &mut out));
        let text = std::str::from_utf8(&out).expect("the response is utf8");
        let mut lines = text.lines();
        let first = Json::parse(lines.next().expect("the first line rides")).expect("json");
        let error = first.get("error").expect("the error rides");
        assert_eq!(
            error.get("code"),
            Some(&Json::Number(JSONRPC_PARSE_ERROR as f64))
        );
        let second = Json::parse(lines.next().expect("the second line rides")).expect("json");
        assert_eq!(
            second.get("error").expect("the error rides").get("code"),
            Some(&Json::Number(JSONRPC_PARSE_ERROR as f64))
        );
        assert!(lines.next().is_none(), "no further response rides");
    }

    #[test]
    fn should_ride_no_response_when_a_stdio_notification_rides() {
        let mut app = app_over("<title>Stdio</title>stdio");
        let (mut transport, tx) = stdio_pair();
        tx.send(StdioFrame::Line(
            br#"{"jsonrpc":"2.0","method":"ping"}"#.to_vec(),
        ))
        .expect("the frame sends");
        tx.send(StdioFrame::Line(Vec::new()))
            .expect("the frame sends");
        let mut out = Vec::new();
        assert!(!transport.pump(&mut app, &mut out));
        assert!(
            out.is_empty(),
            "the notification + the empty line ride no response"
        );
    }

    #[test]
    fn should_report_tool_failure_when_a_stdio_tools_call_fails_its_gate() {
        let mut app = app_over("<title>Stdio</title>stdio");
        let (mut transport, tx) = stdio_pair();
        tx.send(StdioFrame::Line(
            br#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"navigate","arguments":{"url":3}}}"#.to_vec(),
        ))
        .expect("the frame sends");
        let mut out = Vec::new();
        assert!(!transport.pump(&mut app, &mut out));
        let response =
            Json::parse(std::str::from_utf8(&out).expect("the response is utf8")).expect("json");
        let result = response.get("result").expect("the result rides");
        assert_eq!(result.get("isError"), Some(&Json::Bool(true)));
    }

    #[test]
    fn should_close_the_stdio_transport_when_the_peer_ends() {
        let mut app = app_over("<title>Stdio</title>stdio");
        let (mut transport, tx) = stdio_pair();
        tx.send(StdioFrame::Eof).expect("the frame sends");
        assert!(
            transport.pump(&mut app, &mut Vec::new()),
            "the EOF closes the transport"
        );
    }

    #[test]
    fn should_close_the_stdio_transport_when_the_cap_is_exceeded() {
        let mut app = app_over("<title>Stdio</title>stdio");
        let (mut transport, tx) = stdio_pair();
        tx.send(StdioFrame::Oversize).expect("the frame sends");
        assert!(
            transport.pump(&mut app, &mut Vec::new()),
            "the oversize closes the transport"
        );
    }

    #[test]
    fn should_close_the_stdio_transport_when_the_write_fails() {
        let mut app = app_over("<title>Stdio</title>stdio");
        let (mut transport, tx) = stdio_pair();
        tx.send(StdioFrame::Line(
            br#"{"jsonrpc":"2.0","id":4,"method":"ping"}"#.to_vec(),
        ))
        .expect("the frame sends");
        assert!(
            transport.pump(&mut app, &mut FailingWriter),
            "the failed write closes the transport"
        );
    }

    #[test]
    fn should_retain_the_stdio_transport_when_the_tick_pumps_a_frame() {
        let mut app = app_over("<title>Stdio</title>stdio");
        let (transport, tx) = stdio_pair();
        app.control_stdio = Some(transport);
        tx.send(StdioFrame::Line(
            br#"{"jsonrpc":"2.0","method":"ping"}"#.to_vec(),
        ))
        .expect("the frame sends");
        app.tick_control_stdio();
        assert!(
            app.control_stdio.is_some(),
            "the transport rides the next tick"
        );
    }

    #[test]
    fn should_close_the_stdio_transport_on_the_tick_when_the_peer_ends() {
        let mut app = app_over("<title>Stdio</title>stdio");
        let (transport, tx) = stdio_pair();
        app.control_stdio = Some(transport);
        tx.send(StdioFrame::Eof).expect("the frame sends");
        app.tick_control_stdio();
        assert!(
            app.control_stdio.is_none(),
            "the EOF closes the transport on the tick"
        );
    }

    #[test]
    fn should_close_the_stdio_transport_on_the_tick_when_the_cap_is_exceeded() {
        let mut app = app_over("<title>Stdio</title>stdio");
        let (transport, tx) = stdio_pair();
        app.control_stdio = Some(transport);
        tx.send(StdioFrame::Oversize).expect("the frame sends");
        app.tick_control_stdio();
        assert!(
            app.control_stdio.is_none(),
            "the oversize closes the transport on the tick"
        );
    }

    #[test]
    fn should_answer_a_parse_error_when_the_line_is_not_json() {
        let mut app = app_over("<title>Ctl</title>ctl");
        app.control = Some(ControlListener::bind(0).expect("the bind succeeds"));
        let response = control_round_trip(&mut app, "not json\n");
        let error = response.get("error").expect("the error rides");
        assert_eq!(
            error.get("code"),
            Some(&Json::Number(JSONRPC_PARSE_ERROR as f64))
        );
        // The window survives the malformed line: the next session rides.
        let state = control_round_trip(
            &mut app,
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
        );
        assert!(state.get("result").is_some());
    }

    // The control plane v1 pins (leg 171 — D179 — the charter P1 D8
    // nouns: input injection + downloads + preferences): the dispatch
    // vectors ride the shared vocabulary over the window's seams; the
    // WebDriver route pins ride the router's shape.

    #[test]
    fn should_type_and_click_when_the_input_commands_ride() {
        // The end-to-end input vector: the parse gate rides the shared
        // grammar, the dispatch rides the injection seams, and the
        // window's observable state carries the effect (the D49
        // discipline — the same path a user's interaction rides).
        let mut app = app_over(TYPING_HTML);
        let click = Json::parse(r#"{"type":"click","x":5,"y":8}"#).expect("parses");
        let result = dispatch_command(
            &mut app,
            parse_command("input", &click).expect("the gate passes"),
        )
        .expect("the command lands");
        assert_eq!(result.get("injected"), Some(&Json::Bool(true)));
        assert!(app.focus.focused().is_some(), "the injected click focuses");
        let text = Json::parse(r#"{"type":"text","text":"C"}"#).expect("parses");
        dispatch_command(
            &mut app,
            parse_command("input", &text).expect("the gate passes"),
        )
        .expect("the command lands");
        assert_eq!(
            app.framebuffer.pixel(C_INK.0, C_INK.1),
            Some(Color::BLACK),
            "the injected text's ink appears"
        );
        let key = Json::parse(r#"{"type":"key","key":"backspace"}"#).expect("parses");
        dispatch_command(
            &mut app,
            parse_command("input", &key).expect("the gate passes"),
        )
        .expect("the command lands");
        assert_eq!(
            app.framebuffer.pixel(C_INK.0, C_INK.1),
            Some(Color::WHITE),
            "the injected named key removes it"
        );
    }

    #[test]
    fn should_list_the_downloads_when_the_command_rides() {
        let store = memory_store();
        let first = store
            .add_download("http://d.test/a", "a", 1_000)
            .expect("the seed lands");
        store
            .add_download("http://d.test/b", "b", 2_000)
            .expect("the seed lands");
        let mut app = app_over_with("<body><p>x</p></body>", None, Some(store), BTreeMap::new());
        let result =
            dispatch_command(&mut app, ControlCommand::ListDownloads).expect("the command lands");
        let downloads = result
            .get("downloads")
            .and_then(Json::as_array)
            .expect("the listing rides");
        assert_eq!(downloads.len(), 2, "both seeds ride");
        // The newest-first order + the store's vocabulary ride.
        let newest = &downloads[0];
        assert_eq!(
            newest.get("url"),
            Some(&Json::String("http://d.test/b".to_owned()))
        );
        assert_eq!(newest.get("filename"), Some(&Json::String("b".to_owned())));
        assert_eq!(
            newest.get("state"),
            Some(&Json::String("initiated".to_owned()))
        );
        assert_eq!(newest.get("bytes_received"), Some(&Json::Number(0.0)));
        assert_eq!(newest.get("total_bytes"), Some(&Json::Null));
        assert_eq!(newest.get("created_at_ms"), Some(&Json::Number(2_000.0)));
        assert_eq!(newest.get("completed_at_ms"), Some(&Json::Null));
        let oldest = &downloads[1];
        assert_eq!(oldest.get("id"), Some(&Json::String(first)));
    }

    #[test]
    fn should_delete_and_clear_downloads_when_the_commands_ride() {
        let store = memory_store();
        let id = store
            .add_download("http://d.test/a", "a", 1_000)
            .expect("the seed lands");
        store
            .add_download("http://d.test/b", "b", 2_000)
            .expect("the seed lands");
        let mut app = app_over_with("<body><p>x</p></body>", None, Some(store), BTreeMap::new());
        // The unknown id fails closed (the harness contract).
        assert!(
            dispatch_command(
                &mut app,
                ControlCommand::DeleteDownload {
                    id: "nope".to_owned()
                }
            )
            .is_err(),
            "the unknown id fails closed"
        );
        // The known id rides.
        let result = dispatch_command(&mut app, ControlCommand::DeleteDownload { id: id.clone() })
            .expect("the command lands");
        assert_eq!(result.get("removed"), Some(&Json::String(id.clone())));
        let listing =
            dispatch_command(&mut app, ControlCommand::ListDownloads).expect("the command lands");
        assert_eq!(
            listing
                .get("downloads")
                .and_then(Json::as_array)
                .expect("rides")
                .len(),
            1,
            "the deletion landed"
        );
        // The clear empties the rest.
        let result =
            dispatch_command(&mut app, ControlCommand::ClearDownloads).expect("the command lands");
        assert_eq!(result.get("cleared"), Some(&Json::Bool(true)));
        let listing =
            dispatch_command(&mut app, ControlCommand::ListDownloads).expect("the command lands");
        assert_eq!(
            listing
                .get("downloads")
                .and_then(Json::as_array)
                .expect("rides")
                .len(),
            0,
            "the clear landed"
        );
    }

    #[test]
    fn should_set_and_read_a_preference_when_the_commands_ride() {
        let mut app = app_over_with(
            "<body><p>x</p></body>",
            None,
            Some(memory_store()),
            BTreeMap::new(),
        );
        let result = dispatch_command(
            &mut app,
            ControlCommand::SetPreference {
                key: "theme".to_owned(),
                value: "dark".to_owned(),
            },
        )
        .expect("the command lands");
        assert_eq!(result.get("key"), Some(&Json::String("theme".to_owned())));
        let listing =
            dispatch_command(&mut app, ControlCommand::ListPreferences).expect("the command lands");
        assert_eq!(listing.get("theme"), Some(&Json::String("dark".to_owned())));
        assert_eq!(
            listing.get("homepage"),
            Some(&Json::Null),
            "unset rides null"
        );
        // The whole vocabulary rides.
        for (key, _) in SETTINGS_KEYS {
            assert!(listing.get(key).is_some(), "{key} rides");
        }
        // The remove rides (the idempotent shape — the absent key is a no-op).
        dispatch_command(
            &mut app,
            ControlCommand::RemovePreference {
                key: "theme".to_owned(),
            },
        )
        .expect("the command lands");
        let listing =
            dispatch_command(&mut app, ControlCommand::ListPreferences).expect("the command lands");
        assert_eq!(listing.get("theme"), Some(&Json::Null));
        // The absent key's remove rides as a no-op.
        dispatch_command(
            &mut app,
            ControlCommand::RemovePreference {
                key: "theme".to_owned(),
            },
        )
        .expect("the no-op rides");
    }

    #[test]
    fn should_fail_closed_when_no_storage_surface_rides() {
        let mut app = app_over("<body><p>x</p></body>");
        assert!(
            dispatch_command(&mut app, ControlCommand::ListDownloads).is_err(),
            "the listing fails closed without a store"
        );
        assert!(
            dispatch_command(&mut app, ControlCommand::ClearDownloads).is_err(),
            "the clear fails closed without a store"
        );
        assert!(
            dispatch_command(&mut app, ControlCommand::ListPreferences).is_err(),
            "the listing fails closed without a store"
        );
        assert!(
            dispatch_command(
                &mut app,
                ControlCommand::SetPreference {
                    key: "theme".to_owned(),
                    value: "dark".to_owned(),
                }
            )
            .is_err(),
            "the set fails closed without a store"
        );
    }

    #[test]
    fn should_classify_the_input_route_when_it_rides() {
        assert_eq!(
            classify("POST", "/session/abc/input"),
            WdRoute::Input("abc".to_owned())
        );
        assert_eq!(
            classify("GET", "/session/abc/input"),
            WdRoute::MethodNotAllowed
        );
        assert_eq!(
            classify("PUT", "/session/abc/input"),
            WdRoute::MethodNotAllowed
        );
        assert_eq!(
            classify("GET", "/session/abc/input/extra"),
            WdRoute::UnknownCommand
        );
    }

    #[test]
    fn should_classify_the_screenshot_route_when_it_rides() {
        assert_eq!(
            classify("GET", "/session/abc/screenshot"),
            WdRoute::Screenshot("abc".to_owned())
        );
        assert_eq!(
            classify("POST", "/session/abc/screenshot"),
            WdRoute::MethodNotAllowed
        );
        assert_eq!(
            classify("PUT", "/session/abc/screenshot"),
            WdRoute::MethodNotAllowed
        );
        assert_eq!(
            classify("GET", "/session/abc/screenshot/extra"),
            WdRoute::UnknownCommand
        );
    }

    #[test]
    fn should_capture_the_screenshot_when_the_webdriver_route_rides() {
        let mut app = app_over("<title>Shot</title>hello");
        let mut sessions = WdSessionStore::new();
        let session = sessions.create(app.active_tab);
        let target = format!("/session/{session}/screenshot");
        let request = webdriver_request("GET", &target, None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        // The W3C shape: the value rides the base64 PNG directly.
        let value = outcome
            .body
            .get("value")
            .and_then(Json::as_str)
            .expect("the value rides");
        assert!(
            value.starts_with("iVBORw0KGgo"),
            "the PNG shape rides: {:.20}…",
            value
        );
        // The dangling session fails closed.
        let request = webdriver_request("GET", "/session/nope/screenshot", None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 404);
    }

    #[test]
    fn should_inject_input_when_the_webdriver_input_route_rides() {
        let mut app = app_over(TYPING_HTML);
        let mut sessions = WdSessionStore::new();
        let session = sessions.create(app.active_tab);
        let target = format!("/session/{session}/input");
        // The click focuses the input (the injection seams ride the
        // winit handler's path through the shared vocabulary).
        let request = webdriver_request("POST", &target, Some(r#"{"type":"click","x":5,"y":8}"#));
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        assert_eq!(
            outcome.body.get("value"),
            Some(&Json::Object(vec![(
                "injected".to_owned(),
                Json::Bool(true)
            )]))
        );
        assert!(app.focus.focused().is_some(), "the injected click focuses");
        // The text types; the named key removes.
        let request = webdriver_request("POST", &target, Some(r#"{"type":"text","text":"C"}"#));
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        assert_eq!(
            app.framebuffer.pixel(C_INK.0, C_INK.1),
            Some(Color::BLACK),
            "the injected text's ink appears"
        );
        let request =
            webdriver_request("POST", &target, Some(r#"{"type":"key","key":"backspace"}"#));
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        assert_eq!(
            app.framebuffer.pixel(C_INK.0, C_INK.1),
            Some(Color::WHITE),
            "the injected named key removes it"
        );
    }

    #[test]
    fn should_fail_closed_when_the_webdriver_input_route_meets_bad_shapes() {
        let mut app = app_over(TYPING_HTML);
        let mut sessions = WdSessionStore::new();
        // The dangling session fails closed.
        let request = webdriver_request(
            "POST",
            "/session/nope/input",
            Some(r#"{"type":"text","text":"x"}"#),
        );
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 404);
        let session = sessions.create(app.active_tab);
        let target = format!("/session/{session}/input");
        // The unknown input kind fails closed.
        let request = webdriver_request("POST", &target, Some(r#"{"type":"bogus"}"#));
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 400);
        // The missing text fails closed.
        let request = webdriver_request("POST", &target, Some(r#"{"type":"text"}"#));
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 400);
        // The malformed body fails closed.
        let request = webdriver_request("POST", &target, Some("not json"));
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 400);
    }

    #[test]
    fn should_drive_the_downloads_when_the_webdriver_storage_routes_ride() {
        let store = memory_store();
        let first = store
            .add_download("http://d.test/a", "a", 1_000)
            .expect("the seed lands");
        store
            .add_download("http://d.test/b", "b", 2_000)
            .expect("the seed lands");
        let mut app = app_over_with("<body><p>x</p></body>", None, Some(store), BTreeMap::new());
        let mut sessions = WdSessionStore::new();
        let session = sessions.create(app.active_tab);
        // The listing rides the shared vocabulary (the newest-first order).
        let target = format!("/session/{session}/downloads");
        let request = webdriver_request("GET", &target, None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        let downloads = value
            .get("downloads")
            .and_then(Json::as_array)
            .expect("the listing rides");
        assert_eq!(downloads.len(), 2, "both seeds ride");
        assert_eq!(
            downloads[0].get("url"),
            Some(&Json::String("http://d.test/b".to_owned())),
            "the newest rides first"
        );
        // The delete rides the known id (the body rides the shared gate).
        let delete_target = format!("/session/{session}/downloads/delete");
        let request = webdriver_request(
            "POST",
            &delete_target,
            Some(&format!(r#"{{"id":"{first}"}}"#)),
        );
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(value.get("removed"), Some(&Json::String(first.clone())));
        // The unknown id fails closed (the dispatch's honest report).
        let request = webdriver_request("POST", &delete_target, Some(r#"{"id":"nope"}"#));
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 500, "the unknown id fails closed");
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(
            value.get("error"),
            Some(&Json::String("unknown error".to_owned()))
        );
        // The listing observes the deletion.
        let request = webdriver_request("GET", &target, None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(
            value
                .get("downloads")
                .and_then(Json::as_array)
                .expect("the listing rides")
                .len(),
            1,
            "the deletion landed"
        );
        // The clear empties the rest.
        let clear_target = format!("/session/{session}/downloads/clear");
        let request = webdriver_request("POST", &clear_target, None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(value.get("cleared"), Some(&Json::Bool(true)));
        let request = webdriver_request("GET", &target, None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(
            value
                .get("downloads")
                .and_then(Json::as_array)
                .expect("the listing rides")
                .len(),
            0,
            "the clear landed"
        );
        // The dangling session fails closed.
        let request = webdriver_request("GET", "/session/nope/downloads", None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 404);
    }

    #[test]
    fn should_drive_the_preferences_when_the_webdriver_storage_routes_ride() {
        let mut app = app_over_with(
            "<body><p>x</p></body>",
            None,
            Some(memory_store()),
            BTreeMap::new(),
        );
        let mut sessions = WdSessionStore::new();
        let session = sessions.create(app.active_tab);
        // The listing rides the known-keys vocabulary (unset rides null).
        let target = format!("/session/{session}/preferences");
        let request = webdriver_request("GET", &target, None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(value.get("theme"), Some(&Json::Null));
        for (key, _) in SETTINGS_KEYS {
            assert!(value.get(key).is_some(), "{key} rides");
        }
        // The set rides the known key + the value.
        let set_target = format!("/session/{session}/preferences/set");
        let request = webdriver_request(
            "POST",
            &set_target,
            Some(r#"{"key":"theme","value":"dark"}"#),
        );
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(value.get("key"), Some(&Json::String("theme".to_owned())));
        assert_eq!(value.get("value"), Some(&Json::String("dark".to_owned())));
        // The listing observes the write.
        let request = webdriver_request("GET", &target, None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(value.get("theme"), Some(&Json::String("dark".to_owned())));
        // The unknown key fails closed (the shared gate's vocabulary).
        let request = webdriver_request("POST", &set_target, Some(r#"{"key":"nope","value":"x"}"#));
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 400);
        // The empty trimmed value fails closed toward remove.
        let request = webdriver_request(
            "POST",
            &set_target,
            Some(r#"{"key":"theme","value":"   "}"#),
        );
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 400);
        // The remove rides (the idempotent shape).
        let remove_target = format!("/session/{session}/preferences/remove");
        let request = webdriver_request("POST", &remove_target, Some(r#"{"key":"theme"}"#));
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(
            value.get("removed"),
            Some(&Json::String("theme".to_owned()))
        );
        // The listing observes the removal (the unset key rides null).
        let request = webdriver_request("GET", &target, None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(value.get("theme"), Some(&Json::Null));
        // The dangling session fails closed.
        let request = webdriver_request("GET", "/session/nope/preferences", None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 404);
    }

    #[test]
    fn should_skip_the_window_validation_when_the_storage_routes_ride_a_dangling_handle() {
        let mut app = app_over_with(
            "<body><p>x</p></body>",
            None,
            Some(memory_store()),
            BTreeMap::new(),
        );
        let mut sessions = WdSessionStore::new();
        // The handle dangles (the tab closed outside the session).
        let session = sessions.create(app.tabs.len());
        let target = format!("/session/{session}/downloads");
        let request = webdriver_request("GET", &target, None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(
            outcome.status, 200,
            "the storage commands ride the app-level seam (the MCP surface's posture — no window state rides; the D49 one-vocabulary discipline: the two surfaces cannot drift)"
        );
        // The window-riding route still validates the handle (the exception is storage-specific).
        let request = webdriver_request("GET", &format!("/session/{session}/url"), None);
        let outcome = handle_request(&mut app, &mut sessions, &request);
        assert_eq!(outcome.status, 404, "the window routes still validate");
    }

    #[test]
    fn should_accept_a_fresh_session_when_the_first_client_disconnects() {
        let mut app = app_over("<title>Ctl</title>ctl");
        app.control = Some(ControlListener::bind(0).expect("the bind succeeds"));
        let addr = app
            .control
            .as_ref()
            .expect("the listener rides")
            .local_addr();
        // The first session: connect, ping, then drop the stream (the
        // EOF band closes the session on the next pump).
        {
            let mut stream = StdTcpStream::connect(addr).expect("the connect succeeds");
            stream
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n")
                .expect("the write succeeds");
            app.tick_control();
        }
        // The second client rides a fresh session.
        let response = control_round_trip(
            &mut app,
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
        );
        assert_eq!(response.get("id"), Some(&Json::Number(2.0)));
        assert!(response.get("result").is_some());
    }

    #[test]
    fn should_close_the_session_when_the_buffer_exceeds_the_cap() {
        let mut app = app_over("<title>Ctl</title>ctl");
        app.control = Some(ControlListener::bind(0).expect("the bind succeeds"));
        let addr = app
            .control
            .as_ref()
            .expect("the listener rides")
            .local_addr();
        let mut stream = StdTcpStream::connect(addr).expect("the connect succeeds");
        // The oversized session: write past the cap in chunks (no
        // newline — the frame never completes). The server closes the
        // session at the cap; the client observes the close (the write
        // fails once the peer is gone).
        let chunk = vec![b'x'; 64 * 1024];
        let mut closed = false;
        for _ in 0..40 {
            match stream.write_all(&chunk) {
                Ok(()) => {}
                Err(_) => {
                    closed = true;
                    break;
                }
            }
            app.tick_control();
        }
        assert!(closed, "the cap close rides");
        // The window survives the cap close: a fresh session rides.
        let response = control_round_trip(
            &mut app,
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}\n",
        );
        assert_eq!(response.get("id"), Some(&Json::Number(3.0)));
    }

    #[test]
    fn should_close_the_session_when_the_client_ends_cleanly_after_reading() {
        let mut app = app_over("<title>Ctl</title>ctl");
        app.control = Some(ControlListener::bind(0).expect("the bind succeeds"));
        let addr = app
            .control
            .as_ref()
            .expect("the listener rides")
            .local_addr();
        // The first client: connect, ping, read the answer (draining the
        // buffer — an unread buffer rides the RST band on drop instead),
        // then drop: the clean-FIN band (the server's read rides
        // `Ok(0)`, the session closes after the final flush).
        {
            let mut stream = StdTcpStream::connect(addr).expect("the connect succeeds");
            stream
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n")
                .expect("the write succeeds");
            app.tick_control();
            stream
                .set_nonblocking(true)
                .expect("the non-blocking set succeeds");
            let mut line = String::new();
            for _ in 0..50 {
                app.tick_control();
                let mut buf = [0u8; 512];
                match stream.read(&mut buf) {
                    Ok(n) if n > 0 => {
                        line.push_str(&String::from_utf8_lossy(&buf[..n]));
                        if line.ends_with('\n') {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
                    Err(err) => panic!("the control read failed: {err}"),
                }
            }
            let first = Json::parse(line.trim_end()).expect("the answer is JSON");
            assert_eq!(first.get("id"), Some(&Json::Number(1.0)));
        } // the clean drop — the server's next read rides `Ok(0)`.
        // The second client rides a fresh session.
        let response = control_round_trip(
            &mut app,
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
        );
        assert_eq!(response.get("id"), Some(&Json::Number(2.0)));
        assert!(response.get("result").is_some());
    }

    // ----------------------------------------------------------------
    // The WebDriver endpoint pins (leg 168 — the charter P1 control
    // plane, D49/D176): the router vectors over the window state + the
    // transport round-trips. The pure pins (the session store, the
    // envelopes, the route classifier, the HTTP codec) ride
    // `webdriver.rs`'s + `webdriver_http.rs`'s own test modules.
    // ----------------------------------------------------------------

    /// Builds one HTTP request fixture over the real codec (the router
    /// pins ride the parsed shape — never a hand-built struct).
    fn webdriver_request(method: &str, target: &str, body: Option<&str>) -> HttpRequest {
        let mut raw = format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n");
        match body {
            Some(body) => {
                raw.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
                raw.push_str(body);
            }
            None => raw.push_str("\r\n"),
        }
        match parse_http_request(raw.as_bytes()) {
            HttpParse::Complete { request, .. } => request,
            other => panic!("the fixture must parse, got {other:?}"),
        }
    }

    /// The WebDriver-transport test client: pumps the loop until one
    /// complete HTTP response lands over the open connection, then
    /// parses the status line + the JSON body (the bounded pump-and-read
    /// shape — the D100 sibling, the control round-trip's HTTP shape).
    fn webdriver_read_response(app: &mut WindowApp, stream: &mut StdTcpStream) -> (u16, Json) {
        let mut buf = Vec::new();
        for _ in 0..50 {
            app.tick_webdriver();
            let mut chunk = [0u8; 512];
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(err) => panic!("the webdriver read failed: {err}"),
            }
            if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&buf[..end]).to_lowercase();
                let len: usize = headers
                    .lines()
                    .find(|line| line.starts_with("content-length:"))
                    .and_then(|line| line.split(':').nth(1))
                    .and_then(|value| value.trim().parse().ok())
                    .unwrap_or(0);
                if buf.len() >= end + 4 + len {
                    break;
                }
            }
        }
        let end = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("the response carries headers");
        let status_line = String::from_utf8_lossy(&buf[..end])
            .lines()
            .next()
            .expect("the status line rides")
            .to_owned();
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("the status rides")
            .parse()
            .expect("the status is a number");
        let body = Json::parse(std::str::from_utf8(&buf[end + 4..]).expect("the body is UTF-8"))
            .expect("the body is JSON");
        (status, body)
    }

    fn webdriver_round_trip(app: &mut WindowApp, request: &str) -> (u16, Json) {
        let addr = app
            .webdriver
            .as_ref()
            .expect("the listener rides")
            .local_addr();
        let mut stream = StdTcpStream::connect(addr).expect("the connect succeeds");
        stream
            .write_all(request.as_bytes())
            .expect("the write succeeds");
        stream
            .set_nonblocking(true)
            .expect("the non-blocking set succeeds");
        webdriver_read_response(app, &mut stream)
    }

    // The control-HTTP transport pins (leg 176 — the charter P1 control
    // plane, D184): the Streamable HTTP MCP transport's round-trips over
    // the real localhost wire (the `webdriver_round_trip` sibling shape).

    /// Builds one raw HTTP/1.1 request for the control-HTTP transport
    /// pins (the pins ride the wire bytes, not the codec — the raw
    /// request shape the client writes).
    fn control_http_request(method: &str, target: &str, body: Option<&str>) -> String {
        let mut raw = format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n");
        match body {
            Some(body) => {
                raw.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
                raw.push_str(body);
            }
            None => raw.push_str("\r\n"),
        }
        raw
    }

    /// The control-HTTP transport test client: pumps the loop until one
    /// complete HTTP response lands over the open connection, then
    /// parses the status line + the raw body bytes (the bounded
    /// pump-and-read shape — the `webdriver_read_response` sibling; the
    /// body rides raw because the 202 notification band carries none).
    fn control_http_read_response(
        app: &mut WindowApp,
        stream: &mut StdTcpStream,
    ) -> (u16, Vec<u8>) {
        let mut buf = Vec::new();
        for _ in 0..50 {
            app.tick_control_http();
            let mut chunk = [0u8; 512];
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(err) => panic!("the control-http read failed: {err}"),
            }
            if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&buf[..end]).to_lowercase();
                let len: usize = headers
                    .lines()
                    .find(|line| line.starts_with("content-length:"))
                    .and_then(|line| line.split(':').nth(1))
                    .and_then(|value| value.trim().parse().ok())
                    .unwrap_or(0);
                if buf.len() >= end + 4 + len {
                    break;
                }
            }
        }
        let end = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("the response carries headers");
        let status_line = String::from_utf8_lossy(&buf[..end])
            .lines()
            .next()
            .expect("the status line rides")
            .to_owned();
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("the status rides")
            .parse()
            .expect("the status is a number");
        (status, buf[end + 4..].to_vec())
    }

    /// The control-HTTP transport round-trip: connects, writes one raw
    /// HTTP request, and reads one response (the `webdriver_round_trip`
    /// sibling shape).
    fn control_http_round_trip(app: &mut WindowApp, request: &str) -> (u16, Vec<u8>) {
        let addr = app
            .control_http
            .as_ref()
            .expect("the listener rides")
            .local_addr();
        let mut stream = StdTcpStream::connect(addr).expect("the connect succeeds");
        stream
            .write_all(request.as_bytes())
            .expect("the write succeeds");
        stream
            .set_nonblocking(true)
            .expect("the non-blocking set succeeds");
        control_http_read_response(app, &mut stream)
    }

    /// Attaches a freshly bound Streamable HTTP listener to the app
    /// (the test injection shape — the production bind rides the run()
    /// band).
    fn app_with_control_http(app: &mut WindowApp) {
        app.control_http =
            Some(ControlHttpListener::bind(0).expect("the control-http bind succeeds"));
    }

    #[test]
    fn should_round_trip_an_initialize_over_the_streamable_http_transport() {
        // The MCP initialize round-trip: the response envelope rides
        // 200 + the application/json body (the protocol version + the
        // server identity — the D175 router's shape).
        let mut app = app_over("<title>Mcp</title>mcp");
        app_with_control_http(&mut app);
        let request = control_http_request(
            "POST",
            "/mcp",
            Some(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#),
        );
        let (status, body) = control_http_round_trip(&mut app, &request);
        assert_eq!(status, 200);
        let json = Json::parse(std::str::from_utf8(&body).expect("the body is UTF-8"))
            .expect("the body is JSON");
        assert_eq!(json.get("jsonrpc"), Some(&Json::String("2.0".to_owned())));
        assert_eq!(json.get("id"), Some(&Json::Number(1.0)));
        let result = json.get("result").expect("the result rides");
        assert_eq!(
            result.get("protocolVersion"),
            Some(&Json::String(MCP_PROTOCOL_VERSION.to_owned()))
        );
        let server_info = result.get("serverInfo").expect("the server info rides");
        assert_eq!(
            server_info.get("name"),
            Some(&Json::String("rowser".to_owned()))
        );
    }

    #[test]
    fn should_answer_a_notification_with_202_and_no_body() {
        // The MCP notification band: a request without an id rides
        // 202 Accepted with no body (the Streamable HTTP shape — the
        // router's `None` posture).
        let mut app = app_over("<title>Mcp</title>mcp");
        app_with_control_http(&mut app);
        let request = control_http_request(
            "POST",
            "/mcp",
            Some(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
        );
        let (status, body) = control_http_round_trip(&mut app, &request);
        assert_eq!(status, 202);
        assert!(body.is_empty(), "the notification band carries no body");
    }

    #[test]
    fn should_keep_the_connection_alive_across_mcp_messages() {
        // The keep-alive shape: two requests ride one connection and
        // both responses ride in order (the HTTP codec's keep-alive
        // loop — the D176 posture extends).
        let mut app = app_over("<title>Mcp</title>mcp");
        app_with_control_http(&mut app);
        let addr = app
            .control_http
            .as_ref()
            .expect("the listener rides")
            .local_addr();
        let mut stream = StdTcpStream::connect(addr).expect("the connect succeeds");
        stream
            .set_nonblocking(true)
            .expect("the non-blocking set succeeds");
        let ping = control_http_request(
            "POST",
            "/mcp",
            Some(r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#),
        );
        stream
            .write_all(ping.as_bytes())
            .expect("the write succeeds");
        let (status, body) = control_http_read_response(&mut app, &mut stream);
        assert_eq!(status, 200);
        let json = Json::parse(std::str::from_utf8(&body).expect("the body is UTF-8"))
            .expect("the body is JSON");
        assert_eq!(json.get("id"), Some(&Json::Number(7.0)));
        let list = control_http_request(
            "POST",
            "/mcp",
            Some(r#"{"jsonrpc":"2.0","id":8,"method":"tools/list"}"#),
        );
        stream
            .write_all(list.as_bytes())
            .expect("the write succeeds");
        let (status, body) = control_http_read_response(&mut app, &mut stream);
        assert_eq!(status, 200);
        let json = Json::parse(std::str::from_utf8(&body).expect("the body is UTF-8"))
            .expect("the body is JSON");
        let result = json.get("result").expect("the result rides");
        let tools = result
            .get("tools")
            .and_then(Json::as_array)
            .expect("the tools array rides");
        assert!(!tools.is_empty(), "the v0 tool vocabulary rides");
    }

    #[test]
    fn should_fail_closed_when_the_message_body_is_not_json() {
        // The parse band: a body that is not valid JSON rides 400 + the
        // JSON-RPC parse-error envelope (the id rides null — the
        // protocol's band shape; the stdio transport's sibling).
        let mut app = app_over("<title>Mcp</title>mcp");
        app_with_control_http(&mut app);
        let request = control_http_request("POST", "/mcp", Some("not json"));
        let (status, body) = control_http_round_trip(&mut app, &request);
        assert_eq!(status, 400);
        let json = Json::parse(std::str::from_utf8(&body).expect("the body is UTF-8"))
            .expect("the body is JSON");
        assert_eq!(json.get("id"), Some(&Json::Null));
        let error = json.get("error").expect("the error rides");
        assert_eq!(
            error.get("code"),
            Some(&Json::Number(JSONRPC_PARSE_ERROR as f64))
        );
    }

    #[test]
    fn should_fail_closed_when_the_message_body_is_not_an_object() {
        // The v0 shape rides no batch: a JSON array body rides 400 +
        // the invalid-request envelope (the MCP spec: the POST body is
        // one JSON-RPC message object).
        let mut app = app_over("<title>Mcp</title>mcp");
        app_with_control_http(&mut app);
        let request = control_http_request("POST", "/mcp", Some("[1,2]"));
        let (status, body) = control_http_round_trip(&mut app, &request);
        assert_eq!(status, 400);
        let json = Json::parse(std::str::from_utf8(&body).expect("the body is UTF-8"))
            .expect("the body is JSON");
        assert_eq!(json.get("id"), Some(&Json::Null));
        let error = json.get("error").expect("the error rides");
        assert_eq!(
            error.get("code"),
            Some(&Json::Number(JSONRPC_INVALID_REQUEST as f64))
        );
    }

    #[test]
    fn should_report_method_not_allowed_when_get_rides_the_endpoint() {
        // The stream band: the v0 server offers no SSE stream at
        // `GET /mcp` (the spec makes the stream optional — the recorded
        // refinement).
        let mut app = app_over("<title>Mcp</title>mcp");
        app_with_control_http(&mut app);
        let request = control_http_request("GET", "/mcp", None);
        let (status, body) = control_http_round_trip(&mut app, &request);
        assert_eq!(status, 405);
        let json = Json::parse(std::str::from_utf8(&body).expect("the body is UTF-8"))
            .expect("the body is JSON");
        assert!(json.get("error").is_some(), "the error body rides");
    }

    #[test]
    fn should_report_not_found_when_the_path_is_not_the_endpoint() {
        // The path band: a path that is not `/mcp` rides 404 (the
        // honest band — the unknown-command shape's sibling).
        let mut app = app_over("<title>Mcp</title>mcp");
        app_with_control_http(&mut app);
        let request = control_http_request("GET", "/nope", None);
        let (status, body) = control_http_round_trip(&mut app, &request);
        assert_eq!(status, 404);
        let json = Json::parse(std::str::from_utf8(&body).expect("the body is UTF-8"))
            .expect("the body is JSON");
        assert!(json.get("error").is_some(), "the error body rides");
    }

    #[test]
    fn should_answer_an_unknown_method_with_the_in_band_jsonrpc_error() {
        // The protocol's in-band error: an unknown method on a valid
        // message rides 200 + the JSON-RPC error envelope (the JSON-RPC
        // shape — the error rides in-band, not as an HTTP band).
        let mut app = app_over("<title>Mcp</title>mcp");
        app_with_control_http(&mut app);
        let request = control_http_request(
            "POST",
            "/mcp",
            Some(r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#),
        );
        let (status, body) = control_http_round_trip(&mut app, &request);
        assert_eq!(status, 200);
        let json = Json::parse(std::str::from_utf8(&body).expect("the body is UTF-8"))
            .expect("the body is JSON");
        assert_eq!(json.get("id"), Some(&Json::Number(3.0)));
        let error = json.get("error").expect("the error rides");
        assert_eq!(
            error.get("code"),
            Some(&Json::Number(JSONRPC_METHOD_NOT_FOUND as f64))
        );
    }

    #[test]
    fn should_answer_status_when_the_webdriver_router_meets_status() {
        let mut app = app_over("<title>Wd</title>wd");
        let mut store = WdSessionStore::new();
        let request = webdriver_request("GET", "/status", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(value.get("ready"), Some(&Json::Bool(true)));
        assert_eq!(
            value.get("message"),
            Some(&Json::String("rowser webdriver v0".to_owned()))
        );
    }

    #[test]
    fn should_create_a_session_when_post_session_rides() {
        let mut app = app_over("<title>Wd</title>wd");
        let mut store = WdSessionStore::new();
        let request = webdriver_request(
            "POST",
            "/session",
            Some(r#"{"capabilities":{"browserName":"x"}}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(
            value.get("sessionId"),
            Some(&Json::String("session-1".to_owned()))
        );
        let capabilities = value.get("capabilities").expect("the capabilities ride");
        assert_eq!(
            capabilities.get("browserName"),
            Some(&Json::String("x".to_owned()))
        );
        let session = store.get("session-1").expect("the session rides");
        assert_eq!(session.current_handle, app.active_tab);
    }

    #[test]
    fn should_fail_closed_when_the_session_is_unknown() {
        let mut app = app_over("<title>Wd</title>wd");
        let mut store = WdSessionStore::new();
        let request = webdriver_request("DELETE", "/session/nope", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 404);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(
            value.get("error"),
            Some(&Json::String("no such session".to_owned()))
        );
    }

    #[test]
    fn should_delete_the_session_when_delete_session_rides() {
        let mut app = app_over("<title>Wd</title>wd");
        let mut store = WdSessionStore::new();
        let request = webdriver_request("POST", "/session", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        let request = webdriver_request("DELETE", "/session/session-1", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        assert_eq!(
            outcome.body,
            Json::Object(vec![("value".to_owned(), Json::Null)])
        );
        assert_eq!(store.len(), 0);
        let request = webdriver_request("DELETE", "/session/session-1", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 404);
    }

    #[test]
    fn should_read_url_and_title_for_the_session_handle() {
        let (mock, _captured) =
            NavMock::new(&[("https://wd.example/page", "<title>Wd</title>page")]);
        let mut app = app_navigating("<title>Start</title>start", mock, None);
        app.base_url = Some(Url::parse("https://wd.example/page").expect("parses"));
        let mut store = WdSessionStore::new();
        store.create(app.active_tab);
        let request = webdriver_request("GET", "/session/session-1/url", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        assert_eq!(
            outcome.body,
            Json::Object(vec![(
                "value".to_owned(),
                Json::String("https://wd.example/page".to_owned())
            )])
        );
        let request = webdriver_request("GET", "/session/session-1/title", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        assert!(outcome.body.get("value").is_some());
    }

    #[test]
    fn should_fail_closed_when_the_session_handle_dangles() {
        let mut app = app_over("<title>Wd</title>wd");
        let mut store = WdSessionStore::new();
        store.create(9);
        let request = webdriver_request("GET", "/session/session-1/url", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 404);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(
            value.get("error"),
            Some(&Json::String("no such window".to_owned()))
        );
    }

    #[test]
    fn should_navigate_when_post_url_rides() {
        let (mock, captured) =
            NavMock::new(&[("https://wd.example/page", "<title>Wd</title>page")]);
        let mut app = app_navigating("<title>Start</title>start", mock, None);
        let mut store = WdSessionStore::new();
        store.create(app.active_tab);
        let request = webdriver_request(
            "POST",
            "/session/session-1/url",
            Some(r#"{"url":"https://wd.example/page"}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        assert_eq!(
            outcome.body,
            Json::Object(vec![("value".to_owned(), Json::Null)])
        );
        assert_eq!(
            app.base_url.as_ref().map(Url::to_string),
            Some("https://wd.example/page".to_owned())
        );
        let saw_fetch = captured
            .lock()
            .expect("the recorder mutex is not poisoned")
            .iter()
            .any(|(url, ..)| url == "https://wd.example/page");
        assert!(saw_fetch, "the mock must see the navigation fetch");
    }

    #[test]
    fn should_switch_to_the_session_handle_before_navigating() {
        let mut app = app_over("<title>Start</title>start");
        dispatch_command(&mut app, ControlCommand::NewTab).expect("the new tab dispatch succeeds");
        assert_eq!(app.active_tab, 1);
        let mut store = WdSessionStore::new();
        store.create(0);
        app.navigation = None;
        let request = webdriver_request(
            "POST",
            "/session/session-1/url",
            Some(r#"{"url":"https://wd.example/"}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        // The window has no navigation surface — the gate fails closed;
        // but the implicit switch to the session's handle rides first.
        assert_eq!(outcome.status, 500);
        assert_eq!(app.active_tab, 0);
    }

    #[test]
    fn should_fail_closed_when_the_url_argument_is_invalid() {
        let mut app = app_over("<title>Wd</title>wd");
        let mut store = WdSessionStore::new();
        store.create(app.active_tab);
        for body in [
            None,
            Some("{}"),
            Some(r#"{"url":""}"#),
            Some(r#"{"url":"not a url"}"#),
        ] {
            let request = webdriver_request("POST", "/session/session-1/url", body);
            let outcome = handle_request(&mut app, &mut store, &request);
            assert_eq!(outcome.status, 400, "the body {body:?} must fail closed");
            let value = outcome.body.get("value").expect("the value rides");
            assert_eq!(
                value.get("error"),
                Some(&Json::String("invalid argument".to_owned()))
            );
        }
    }

    #[test]
    fn should_execute_script_when_execute_sync_rides() {
        let mut app = app_over("<title>Wd</title>wd");
        let mut store = WdSessionStore::new();
        store.create(app.active_tab);
        let request = webdriver_request(
            "POST",
            "/session/session-1/execute/sync",
            Some(r#"{"script":"1+1"}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        assert_eq!(
            outcome.body,
            Json::Object(vec![("value".to_owned(), Json::Number(2.0))])
        );
    }

    #[test]
    fn should_fail_closed_on_the_execute_sync_gates() {
        let mut app = app_over("<title>Wd</title>wd");
        let mut store = WdSessionStore::new();
        store.create(app.active_tab);
        // A script error rides the javascript error shape.
        let request = webdriver_request(
            "POST",
            "/session/session-1/execute/sync",
            Some(r#"{"script":"throw 1"}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 500);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(
            value.get("error"),
            Some(&Json::String("javascript error".to_owned()))
        );
        // Non-empty arguments fail closed (the v0 no-binding posture).
        let request = webdriver_request(
            "POST",
            "/session/session-1/execute/sync",
            Some(r#"{"script":"1","args":[1]}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 400);
        // An absent script fails closed.
        let request = webdriver_request("POST", "/session/session-1/execute/sync", Some("{}"));
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 400);
        // A malformed body fails closed.
        let request =
            webdriver_request("POST", "/session/session-1/execute/sync", Some("not json"));
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 400);
    }

    #[test]
    fn should_list_window_handles_and_read_the_current_window() {
        let mut app = app_over("<title>Wd</title>wd");
        dispatch_command(&mut app, ControlCommand::NewTab).expect("the new tab dispatch succeeds");
        let mut store = WdSessionStore::new();
        store.create(0);
        let request = webdriver_request("GET", "/session/session-1/window/handles", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        assert_eq!(
            outcome.body,
            Json::Object(vec![(
                "value".to_owned(),
                Json::Array(vec![
                    Json::String("0".to_owned()),
                    Json::String("1".to_owned()),
                ])
            )])
        );
        let request = webdriver_request("GET", "/session/session-1/window", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(
            outcome.body,
            Json::Object(vec![("value".to_owned(), Json::String("0".to_owned()))])
        );
    }

    #[test]
    fn should_switch_window_when_post_window_rides() {
        let mut app = app_over("<title>Wd</title>wd");
        dispatch_command(&mut app, ControlCommand::NewTab).expect("the new tab dispatch succeeds");
        let mut store = WdSessionStore::new();
        store.create(0);
        let request = webdriver_request(
            "POST",
            "/session/session-1/window",
            Some(r#"{"handle":"1"}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        assert_eq!(app.active_tab, 1);
        assert_eq!(
            store
                .get("session-1")
                .expect("the session rides")
                .current_handle,
            1
        );
        // An out-of-range handle fails closed; a non-numeric one too.
        let request = webdriver_request(
            "POST",
            "/session/session-1/window",
            Some(r#"{"handle":"9"}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 404);
        let request = webdriver_request(
            "POST",
            "/session/session-1/window",
            Some(r#"{"handle":"x"}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 400);
    }

    #[test]
    fn should_open_a_window_when_window_new_rides() {
        let mut app = app_over("<title>Wd</title>wd");
        let mut store = WdSessionStore::new();
        store.create(0);
        let request = webdriver_request(
            "POST",
            "/session/session-1/window/new",
            Some(r#"{"type":"tab"}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        assert_eq!(
            outcome.body,
            Json::Object(vec![("value".to_owned(), Json::String("1".to_owned()))])
        );
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active_tab, 1);
        assert_eq!(
            store
                .get("session-1")
                .expect("the session rides")
                .current_handle,
            1
        );
        // The "window" type rides the same tab shape (the v0 posture).
        let request = webdriver_request(
            "POST",
            "/session/session-1/window/new",
            Some(r#"{"type":"window"}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        // An unknown type fails closed.
        let request = webdriver_request(
            "POST",
            "/session/session-1/window/new",
            Some(r#"{"type":"frame"}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 400);
    }

    #[test]
    fn should_close_a_window_when_delete_window_rides() {
        let mut app = app_over("<title>Wd</title>wd");
        dispatch_command(&mut app, ControlCommand::NewTab).expect("the new tab dispatch succeeds");
        let mut store = WdSessionStore::new();
        store.create(1);
        let request = webdriver_request("DELETE", "/session/session-1/window", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 200);
        assert_eq!(app.tabs.len(), 1);
        // The session follows the window's new active tab.
        assert_eq!(
            store
                .get("session-1")
                .expect("the session rides")
                .current_handle,
            app.active_tab
        );
        // An out-of-range handle fails closed.
        store
            .get_mut("session-1")
            .expect("the session rides")
            .current_handle = 9;
        let request = webdriver_request("DELETE", "/session/session-1/window", None);
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 404);
    }

    #[test]
    fn should_fail_closed_when_the_navigate_surface_is_absent() {
        let mut app = app_over("<title>Wd</title>wd");
        app.navigation = None;
        let mut store = WdSessionStore::new();
        store.create(app.active_tab);
        let request = webdriver_request(
            "POST",
            "/session/session-1/url",
            Some(r#"{"url":"https://wd.example/"}"#),
        );
        let outcome = handle_request(&mut app, &mut store, &request);
        assert_eq!(outcome.status, 500);
        let value = outcome.body.get("value").expect("the value rides");
        assert_eq!(
            value.get("error"),
            Some(&Json::String("unknown error".to_owned()))
        );
    }

    #[test]
    fn should_answer_and_keep_when_the_webdriver_client_round_trips() {
        let mut app = app_over("<title>Wd</title>wd");
        app.webdriver = Some(WebDriverListener::bind(0).expect("the bind succeeds"));
        let (status, body) = webdriver_round_trip(
            &mut app,
            "GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        let value = body.get("value").expect("the value rides");
        assert_eq!(value.get("ready"), Some(&Json::Bool(true)));
    }

    #[test]
    fn should_keep_the_connection_when_the_client_reuses_it() {
        let mut app = app_over("<title>Wd</title>wd");
        app.webdriver = Some(WebDriverListener::bind(0).expect("the bind succeeds"));
        let addr = app
            .webdriver
            .as_ref()
            .expect("the listener rides")
            .local_addr();
        let mut stream = StdTcpStream::connect(addr).expect("the connect succeeds");
        stream
            .set_nonblocking(true)
            .expect("the non-blocking set succeeds");
        // The first request over the connection.
        stream
            .write_all(b"GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .expect("the first write succeeds");
        let (status, body) = webdriver_read_response(&mut app, &mut stream);
        assert_eq!(status, 200);
        assert!(body.get("value").is_some());
        // The second request rides the same connection (keep-alive).
        stream
            .write_all(b"GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .expect("the second write succeeds");
        let (status, body) = webdriver_read_response(&mut app, &mut stream);
        assert_eq!(status, 200);
        assert!(body.get("value").is_some());
    }

    #[test]
    fn should_buffer_a_partial_request_when_it_arrives_in_two_writes() {
        let mut app = app_over("<title>Wd</title>wd");
        app.webdriver = Some(WebDriverListener::bind(0).expect("the bind succeeds"));
        let addr = app
            .webdriver
            .as_ref()
            .expect("the listener rides")
            .local_addr();
        let mut stream = StdTcpStream::connect(addr).expect("the connect succeeds");
        stream
            .write_all(b"GET /stat")
            .expect("the first write succeeds");
        stream
            .set_nonblocking(true)
            .expect("the non-blocking set succeeds");
        app.tick_webdriver();
        stream
            .write_all(b"us HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .expect("the second write succeeds");
        let (status, body) = webdriver_read_response(&mut app, &mut stream);
        assert_eq!(status, 200);
        assert!(body.get("value").is_some());
    }

    #[test]
    fn should_close_the_session_when_the_client_drops() {
        let mut app = app_over("<title>Wd</title>wd");
        app.webdriver = Some(WebDriverListener::bind(0).expect("the bind succeeds"));
        let addr = app
            .webdriver
            .as_ref()
            .expect("the listener rides")
            .local_addr();
        let stream = StdTcpStream::connect(addr).expect("the connect succeeds");
        stream
            .set_nonblocking(true)
            .expect("the non-blocking set succeeds");
        // The clean drop — the server's next read rides `Ok(0)`.
        app.tick_webdriver();
        drop(stream);
        app.tick_webdriver();
        // The second client rides a fresh connection.
        let (status, body) = webdriver_round_trip(
            &mut app,
            "GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        assert!(body.get("value").is_some());
    }
}
