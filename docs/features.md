# Feature plan

**Priority legend**

- **P0** — required for the first usable alpha (Linux, technical users).
- **P1** — required for a public alpha that can be a daily driver for some people.
- **P2** — later / nice-to-have / gated on upstream engine work.
- **X** — explicitly out of scope for now (needs a business or licensing decision to revisit).

Features marked **engine** depend on Servo (or upstream contributions); everything else is our
shell/product work. See [feasibility.md](feasibility.md) for the engine choice and
[roadmap.md](roadmap.md) for sequencing.

## 1. Product principles

1. **Lean by default**: idle hello-world page in the ~90–150 MiB PSS class on Linux; no
   process explosion for a single tab; visible memory dashboard.
2. **Fast where it matters**: startup, navigation, scrolling, typing. Don't chase JS benchmark
   crowns at the cost of memory.
3. **Modern web compat is a trajectory**: track WPT + top-site smoke tests; fix the sites people
   actually use; be transparent about gaps (streaming/DRM).
4. **Privacy-first defaults**: HTTPS-only, tracker/ad blocking on by default with easy allowlist,
   minimal telemetry (opt-in), clear data controls.
5. **One job per layer**: engine behind a thin façade; UI and state in our crates; storage in
   SQLite; platform-specific code isolated.
6. **Accessible and keyboard-first**: every action reachable by keyboard; UI accessible via
   AccessKit; page accessibility inherited from Servo.

## 2. Core browsing

| # | Feature | Priority | Acceptance criteria / notes |
|---|---|---|---|
| C1 | Tabs (new, close, switch, reorder, restore closed, pinned) | P0 | Keyboard shortcuts, middle-click open, drag reorder if UI allows; active/inactive state |
| C2 | Omnibox / address bar | P0 | URL entry + search fallback (configurable search engine); shows security state (HTTPS, cert info); supports copy/paste, IME |
| C3 | Navigation | P0 | Back/forward/reload/stop/home; keyboard shortcuts; per-tab history |
| C4 | History | P0 | SQLite; searchable list; clear range/site; visited state feeds omnibox suggestions |
| C5 | Bookmarks | P0 | Add/remove/edit; folders optional; bookmarks bar optional; SQLite |
| C6 | Downloads | P0 | Initiate, pause/resume where server supports ranges, cancel, retry; progress; open containing folder; history with state; safe filename handling |
| C7 | Find in page | P0 | Match highlight, next/prev, case/diacritic option; works with iframes where engine permits |
| C8 | Zoom & fullscreen | P0 | Per-site zoom persistence; fullscreen video/page; restore state |
| C9 | Session restore | P0 | Restore windows/tabs on crash and normal restart; don't lose typed form data where feasible |
| C10 | Private window / profiles | P0 | Private session doesn't persist history/cookies/site data; profile directory support; UI indicator |
| C11 | Settings | P0 | Search engine, homepage/new tab, theme, downloads dir, privacy toggles, experimental features flag; stored in a plain config file + SQLite |
| C12 | Context menus | P0 | Page (back, reload, save, copy link/image, open in new tab), link, image, selection, input |
| C13 | Error pages | P0 | Network errors, invalid URL, crashed tab with reload; actionable messages |
| C14 | Keyboard shortcuts & command palette | P0 | Common browser shortcuts; `Ctrl/Cmd+K` command palette for all actions |
| C15 | Tabs sidebar / vertical tabs | P1 | Optional; useful with many tabs |
| C16 | Tab search & tab groups | P2 | With many tabs; tags/colors; persisted |
| C17 | Reader mode | P2 | Readability extraction from DOM; only if we can do it well |
| C18 | Save page / print | P1/P2 | Save HTML + resources; print-to-PDF requires platform/engine work — evaluate |
| C19 | Picture-in-Picture for video | P1 | `requestPictureInPicture` or shell-level overlay |
| C20 | User scripts / custom CSS | P2 | Optional power-user feature; sandboxed; not WebExtensions |

## 3. Engine, HTML/CSS and Web APIs (tracked via Servo + upstream work)

These are **engine** features; our job is to enable the right prefs, test, and contribute fixes.

| # | Area | Priority | Current status (Dec 2026) / notes |
|---|---|---|---|
| E1 | HTML5 parsing, DOM, events, forms | P0 | Servo: HTML 87.6% WPT, DOM 96.3%; forms improved in 0.9.0; expect edge-case bugs |
| E2 | CSS: modern layout (flex/grid/positioning/table), cascade, variables, animations, transitions, media/container queries, fonts | P0 | Servo WPT CSS 53.8% snapshot; 0.9.0 added align-content, text-underline-offset, @property animation, popover/dialog styling; accelerate via upstream fixes |
| E3 | Text/layout internationalization: RTL, vertical writing, CJK, emoji, fonts | P1 | Vertical writing/RTL experimental or in progress in Servo; test scripts/fallback |
| E4 | Shadow DOM, custom elements, templates, slots | P1 | Servo DOM 96.3%; verify component-heavy sites |
| E5 | SVG, Canvas2D, images (AVIF/WebP/JPEG/PNG) | P0/P1 | Verify; native SVG work in progress upstream |
| E6 | WebGL / WebGL2 | P1 | WebGL works; WebGL2 behind experimental flag in Servo |
| E7 | WebGPU | P2 | Behind flag in Servo; enable with experimental toggle once stable |
| E8 | JavaScript (ES2023+), modules, import maps, workers | P0 | SpiderMonkey; strong JS/Wasm conformance |
| E9 | WebAssembly | P0 | 99.2% WPT |
| E10 | Fetch/XHR/WebSocket/SSE/Streams | P0/P1 | Verify; fetch WPT 72.8% in snapshot → contributes to site breakage |
| E11 | Storage: cookies, localStorage/sessionStorage, IndexedDB, Cache API | P0/P1 | IndexedDB behind pref; Service Workers/Cache behind pref; enable/test |
| E12 | CORS, CSP, mixed content, referrer policy, cookies policy | P0 | Mostly engine-side; verify security defaults |
| E13 | Service Workers / offline web apps | P2 (engine) | Experimental in Servo; important for many modern sites but risky; track upstream |
| E14 | WebRTC (audio/video/data channels) | P2 | Behind pref in Servo; needs camera/mic permissions + GStreamer webrtc plugins |
| E15 | WebAudio | P1 | In Servo; Delay/Convolver nodes added recently; test against real apps |
| E16 | History API, SPA navigation, scroll restoration | P0 | Verify on real sites |
| E17 | Notifications, permissions, geolocation | P1/P2 | Permissions UI is ours; engine hooks exist or need prefs |
| E18 | WebAuthn / passkeys | P2 | Verify engine support; users can log in with passwords meanwhile |
| E19 | MathML | P2 | Early upstream |
| E20 | WebXR, Bluetooth, USB, Serial, MIDI, NFC | X/P2 | Not needed for v1; high security surface; keep disabled |
| E21 | PDF viewing | P1/P2 | Servo has no built-in PDF viewer; options: system viewer, in-app PDFium (heavy, third-party), or defer |
| E22 | Service Worker-based PWAs / install | P2 | Gated on Service Workers + engine work |

## 4. Media & downloads

| # | Feature | Priority | Acceptance criteria / notes |
|---|---|---|---|
| M1 | Progressive `<audio>` / `<video>` playback | P0 | GStreamer; **verified VP8 + Opus WebM** in Servo 0.9.0 nightly; controls, seeking, loop, mute/volume — **the media element rendering v0 landed at leg 169 (D177)**: the layout identity + the display defaults + the sizing (`<video>` block 300×150; `<audio>` 300×28 bar with controls, hidden without) + the controls-bar paint surface riding the realm display state (the play/pause glyph + the progress track/fill + the time text) — **the interaction v0 + the playback cadence landed at leg 170 (D178)**: the controls-bar hit (the button-zone play/pause toggle + the track seek over the D60-parser-id realm seams — the realm duration gate) + the tick-driven repaint cadence (the 100 ms wake re-arm while playing); **the video-area click-to-toggle refinement landed at leg 175 (D183)**: the `<video>` box's area above the controls bar rides the click-to-toggle shape (the browser's click-a-video posture — play + pause); **the WebM container demux v0 landed at leg 185 (D193)**: the zero-dep EBML/Matroska parse layer in `rowser-media` (the EBML header walk + the DocType gate + the Segment Info (the timestamp scale + the duration in seconds) + the Tracks block (the track records — the type/codec/audio-rate/channels/pixel-dimension surface) + the stop-at-Cluster v0 walk) + the pipeline dispatch seam extended to the WebM family (`video/webm` + `audio/webm` — the D174 mediatype seam's `test.webm` shape now demuxes its container metadata through the D173 tick) — **the WebM cluster payload walk v0 landed at leg 186 (D194)**: the Segment walk consumes every Cluster — the `SimpleBlock`/`BlockGroup` blocks ride as the `WebmBlock` records (the inline VINT track number + the measured fixed 2-byte big-endian signed relative timecode + the absolute timecode pairing + the keyframe flag + the payload copy; the bounded block collection with the fail-closed cap) **the audio output seat v0 landed at leg 187 (D195)**: the cpal device sink (`rowser-media`'s `output` module — the `AudioSink` trait + the `CpalSink::open_default` + the bounded `SampleQueue` — the crate's first dependency, cpal 0.15.3 Apache-2.0) + the app-side playback push wiring (the `PcmPayload` + the pure `output_action` core — the 0.5 s lookahead window + the seek/loop/re-load re-prime + the pause flush + the rate gate + the gain from the element's `volume`/`muted`) + the window's `audio_sink` (the production windowed entry opens the default sink) — the WAV family is now audible through the device sink; the complex decoders (VP8/VP9/Vorbis/Opus) + the FLAC/MP3/Ogg decoders + the drag-seek/keyboard-controls/volume refinements ride later legs |
| M2 | Captions / subtitles (`<track>`, WebVTT) | P0 | Servo renders captions (0.8.0+); test styling/languages — **the WebVTT parser v0 landed at leg 178 (D186)**: the fail-closed parse gate (the UTF-8 + the BOM strip + the CRLF normalization + the optional `WEBVTT` header + the NOTE/STYLE/REGION skips + the timestamp range gates) + the cue records (the timing seconds + the raw text + the optional identifier) in `rowser-media` — **the `<track>` realm surface v0 landed at leg 179 (D187)**: the recognition + the hidden state + the attribute seed + the getter-only surface + the media-pairing discovery seam (`JsEngine::media_track_intents`) — **the host fetch v0 landed at leg 180 (D188)**: the tick's captions fetch pass pairs each paired track's fetched cues (the D170 loader + the D186 parser) with the media element through the which-th token (`MediaHostState`'s cue store) — **the cue display v0 landed at leg 181 (D189)**: the active `<track>` cue's text rides the video area (the bottom-centered line stack — the band-glyph surface at scale 2; the half-open `[start, end)` window selection; the element-map id pairing — `JsEngine::media_element_ids` reshapes the store's token) — **the realm-side `track`/`readyState` surface v0 landed at leg 182 (D190)**: the stable `TextTrack` object (the `readyState`/`mode`/`label`/`kind`/`srclang` accessors) + the host-feed ready-state seam (the captions fetch pass feeds LOADED after a successful parse and ERROR after a load/parse failure) — **the realm-side caption cue feed v0 landed at leg 183 (D191)**: the stable `cues`/`activeCues` list surfaces on the `TextTrack` object (the array shape with the `item` method + the cue objects carrying the `startTime`/`endTime`/`text`/`id` getter surface over their own hidden state) + the live `activeCues` recompute (the D61 ancestor-chain pairing + the hidden `currentTime` read + the half-open `[start, end)` window selection — the realm-side live shape, fresh without a per-tick host feed) + the host-feed cue seam (`JsEngine::media_note_track_cues` — the fetch pass's success band feeds the parsed cue list before the ready-state LOADED feed) — **the realm-side cue-event vocabulary v0 landed at leg 184 (D192)**: the hidden `last_active` snapshot field + the feed-time baseline silence (`note_track_cues` establishes the snapshot at feed time — the pre-play posture never fires; the WPT `no-cuechange-before-play` shape) + the `check_cue_events` pass dispatching `cuechange` at the track element on an active-set change (the object-identity change detection — the D189 `element_id_of` precedent; the D57/D61 model over the D172 bubbles shape; the D115 host-originated per-listener drain; the D191 lazy `activeCues` recompute stands untouched — the listener reads it fresh inside the dispatch) + the `JsEngine::media_check_cue_events` seam + the `tick_media` cue-event pass (report-and-continue — the D26 posture) — the cue styling + the track selection/mode machinery ride later legs |
| M3 | Fullscreen video, media keys, MediaSession | P1 | OS integration for play/pause/next; now-playing metadata |
| M4 | Codec set: VP8/VP9/AV1, Opus/Vorbis, FLAC/WAV, MP3 | P0/P1 | Royalty-free first; ship GStreamer plugin set; verify each codec |
| M5 | H.264/AAC (MP4) support | P1 | Legal review + GStreamer libav or platform decoders; hardware decode via VA-API/VideoToolbox/Media Foundation |
| M6 | Hardware-accelerated video decode | P1 | Platform backends; battery/CPU win; validate on Linux first |
| M7 | Picture-in-Picture | P1 | Shell overlay or engine API |
| M8 | WebAudio (games/editors) | P1 | Engine; verify real apps |
| M9 | WebRTC audio/video/screen share | P2 | Engine + permissions UI + GStreamer webrtc plugins; camera/mic indicator |
| M10 | MSE adaptive streaming (YouTube/Twitch/DASH/HLS via MSE) | P2 (engine, big) | Not in Servo today; upstream project or sponsor; show compatibility notice until then |
| M11 | WebCodecs | P2 (engine) | Not in Servo today; needed by some conferencing/streaming apps |
| M12 | EME / DRM (Widevine/PlayReady/FairPlay) | X | Requires CDM licence; Netflix/Spotify/paid content won't work until revisited |
| M13 | MediaRecorder / capture | P2 | Check upstream; not core |
| M14 | File downloads | P0 | HTTP(S), data/blob URLs; resumable with Range; pause/cancel; filename sanitization; download shelf/panel |
| M15 | Download safety | P1 | MIME/extension warnings, block executables by default? (configurable), optional blocklist; never auto-open |
| M16 | "DLC"/purchased content | X | Protected downloads require DRM; plain downloadable files work as M14 |

## 5. Networking, privacy & security

| # | Feature | Priority | Notes |
|---|---|---|---|
| N1 | HTTP/1.1, HTTP/2, TLS 1.3, compression, caching | P0 | Inherited from Servo's network stack; verify h2/HTTP cache; **HTTP/3/QUIC** — P2 (verify Servo support, likely upstream) |
| N2 | Cookie jars, SameSite, third-party cookie blocking | P0/P1 | Default: block third-party cookies (configurable); site data manager |
| N3 | HTTPS-only mode + mixed content blocking | P0 | Fail closed with clear interstitial; per-site exception UX |
| N4 | Certificate viewer / TLS errors | P0 | Show issuer/validity; never offer unsafe bypass silently |
| N5 | Safe Browsing / phishing & malware blocklist | P1 | Local blocklist by default; optional remote lookup with privacy caveats |
| N6 | Tracker/ad blocking | P1 | `adblock-rust` style engine + filter lists; per-site toggle; cosmetic filtering if feasible; memory/CPU win |
| N7 | DNS-over-HTTPS / proxy / PAC | P1/P2 | Configurable DoH resolver; system proxy then explicit proxy; PAC via JS? (P2) |
| N8 | Permissions & site settings | P0 | Camera/mic/geolocation/notifications/clipboard/fullscreen; per-origin persistence; UI indicators |
| N9 | Private sessions / clear browsing data | P0 | Clear on close; granular clearing UI |
| N10 | Password manager | P1 | OS keyring/secret service; autofill; generate passwords; no plaintext storage; never log secrets |
| N11 | Autofill (addresses/cards) | P2 | Local encrypted store; optional |
| N12 | Fingerprinting resistance | P2 | Preset profiles (standard/strict); don't break sites by default |
| N13 | Content Security Policy, CORS, HSTS | P0 (engine) | Inherited; verify enforcement with WPT/security tests |
| N14 | Site isolation & sandboxing | P1 (security) | Multiprocess content + sandbox validation; default configuration depends on stability; **do not call bank-safe until done** |
| N15 | Crash isolation / recovery | P1 | Tab/process crash detection; reload UI; crash reports opt-in, no PII |
| N16 | HTTPS certificates / HSTS preload / CT | P1 | Verify Servo coverage; OCSP/CRLite soft-fail policy documented |
| N17 | Antivirus/download scanning integration | P2 | Optional OS integration or local ClamAV-style hook |
| N18 | Tab memory controls (discard/suspend) | P0 | Auto-discard hidden tabs after time/low memory; exclude audio/forms/pinned; manual "discard tab" |
| N19 | Resource usage page (`about:memory`/task manager) | P0 | Per-tab memory/CPU estimate; kill/discard from UI |

## 6. Devtools, accessibility, automation

| # | Feature | Priority | Notes |
|---|---|---|---|
| D1 | Web inspector / devtools | P1 | Servo devtools server (Firefox RDP-compatible); can we embed or bridge to Firefox devtools UI? At minimum enable remote devtools + console/network access |
| D2 | View source / save page | P1 | Source viewer with syntax highlighting; save complete page (HTML + assets) |
| D3 | Remote debugging / WebDriver | P1 | Servo WebDriver server + CI harness for top-site smoke tests and our own tests |
| D4 | Accessibility tree + screen reader | P1 | AccessKit integration; Servo accessibility work in progress; test with Orca/NVDA/VoiceOver |
| D5 | Keyboard navigation & focus | P0 | Full UI keyboard access; visible focus; page focus inherited |
| D6 | App-level logging & diagnostics | P1 | Structured logs (tracing), crash dumps (minidump), exportable diagnostics; no secrets/PII |
| D7 | Experimental features panel | P0 | Toggle Servo experimental prefs (WebGL2, WebGPU, WebRTC, etc.) with warnings; stored in config |
| D8 | Agent control surface: MCP server + WebDriver automation | P1 | rowser exposes an **MCP (Model Context Protocol) server** and a **WebDriver-compatible automation endpoint** so an external agent harness can programmatically drive navigation, tabs/windows, input (keyboard/mouse/touch), JavaScript evaluation, DOM and screenshot capture, downloads, preferences, and every browser feature — a thin control plane over the shell/devtools APIs, not a parallel code path. Human-approved scope addition (charter, 2026-12-29); decision **D49** in `decisions.md`; implementation lands Phase 4+ after the browser shell exists — **v0 control surface landed at leg 167 (D175)**: the MCP JSON-RPC seam (initialize/ping/tools/list/tools/call + the seven v0 tools — navigate/evaluate/state/new_tab/close_tab/switch_tab/list_tabs) over the localhost line transport (`--control <port>`), riding the window's existing seams (the D159 omnibox + the realm evaluate + the D162 tabs); **the WebDriver endpoint v0 landed at leg 168 (D176)**: the W3C WebDriver classic wire protocol over the from-scratch HTTP/1.1 codec (`--webdriver <port>`) — the v0 command set (status/session/url/title/execute-sync/windows) riding the shared control vocabulary; **the control plane v1 landed at leg 171 (D179)**: the remaining pure-glue D8 nouns — input injection (the MCP `input` tool + the WebDriver `POST /session/{id}/input` route — the text/key/click grammar over the window's injection seams, the winit handler's pressed path verbatim) + downloads (the list/delete/clear commands over the D142 store seams) + preferences (the list/set/remove commands over the D160 settings seams); **the DOM capture v0 landed at leg 172 (D180)**: the `dom` MCP tool — the `rowser-dom` HTML serializer (`Document::to_html` — the parser's inverse walk; the void set rides the parser's single source) over the presented document tree (the D83 snapshot keeps it realm-fresh across script mutations; the no-document posture fails closed); **the screenshot capture v0 landed at leg 173 (D181)**: the `screenshot` MCP tool — the presented framebuffer rides as the capture source (the windowed pipeline rasterizes into the CPU-side buffer, so the capture rides `encode_png` + the D97 base64 single source with no GPU readback) + the W3C `GET /session/{id}/screenshot` route (the value rides the base64 PNG — one capture body, both surfaces); every named D8 noun now rides at v0 — **the standard MCP stdio transport landed at leg 174 (D182)**: the newline-delimited JSON-RPC over stdin/stdout (`--control-stdio`) — the reader thread + the tick-pumped window side + the stdout contract (the window-mode stdout carries only the protocol — the lifecycle reports ride stderr); **the standard MCP Streamable HTTP transport landed at leg 176 (D184)**: the JSON-RPC 2.0 over HTTP POST on the localhost `/mcp` (`--control-http <port>`) — the route gate (POST serves; GET/DELETE /mcp rides the honest 405 — the v0 shape serves no SSE stream) + the response bands (the response message rides 200 + application/json, the notification rides 202 + no body) riding the shared `handle_mcp_message` router (the D49 discipline) + the tick-pumped localhost listener (the D176 sibling shape); **the control plane v6 landed at leg 177 (D185)**: the WebDriver downloads/preferences routes — `GET /session/{id}/downloads` + `POST /session/{id}/downloads/delete` + `POST /session/{id}/downloads/clear` + `GET /session/{id}/preferences` + `POST /session/{id}/preferences/set` + `POST /session/{id}/preferences/remove` — the mutation bodies ride the shared MCP tool gate (one gate, both surfaces) over the shared dispatch vocabulary; both mandated surfaces now carry the full charter vocabulary (navigation/tabs/input/JS/DOM/screenshot/downloads/preferences); the protocol-version negotiation + the concurrent sessions + the WebDriver refinements (capability matching/arguments binding/element commands/stable handles) ride later legs |

## 7. Platform & integration

| # | Feature | Priority | Notes |
|---|---|---|---|
| PL1 | Linux: Wayland + X11 | P0 | winit; fractional scaling/HiDPI; input methods (IME) |
| PL2 | Linux packaging: AppImage + .deb (later Flatpak) | P0 | Self-contained GStreamer plugins if licensing allows; signed builds |
| PL3 | Auto-update | P1 | Signed update channel, delta or full; rollback; manual "check for updates" |
| PL4 | macOS port | P1 | winit/AppKit; hardened runtime; notarization; Metal backend; GStreamer bundling |
| PL5 | Windows port | P1 | winit/Win32; D3D backend; GStreamer/Media Foundation; code signing |
| PL6 | System integration: file dialogs, notifications, clipboard, media keys, dark mode | P1 | Platform crates (rfd, notify-rust, arboard, etc.) |
| PL7 | Android | P2 | Servo has Android embedder; UI rewrite; later |
| PL8 | Crash reporter | P1 | Opt-in, privacy-preserving; local dump + optional upload |
| PL9 | Headless CLI / screenshots / kiosk | P2 | Reuse Servo headless; useful for testing and automation |
| PL10 | Sync (bookmarks/history) | P2 | End-to-end encrypted, self-hostable; not in v1 |
| PL11 | Start-up performance | P0 | Warm start < 1 s to window, local page paint < 2 s on dev machine; measure in CI |

## 8. Explicit non-goals for v1 (revisit later)

- **Full WebExtensions API**: huge surface, security review, and store ecosystem; not worth it
  before the browser is stable. Built-in adblock + userscripts cover the common need.
- **DRM-protected streaming** (Netflix/Spotify/Disney+/paid DLC): needs CDM licences.
- **WebXR / WebBluetooth / WebUSB / WebSerial / WebMIDI / WebNFC**: high risk, niche for our
  audience; keep engine features off by default.
- **Payments / WebAuthn / advanced credentials**: verify what Servo already supports; don't
  build bespoke until needed.
- **Mobile / tablet UI**, **cloud sync**, **AI assistant features**, **extension store**.
- **"Chrome-compatible" proprietary APIs** and **bundling Widevine**.
- **Running arbitrary native code** (Native Messaging etc.).

## 9. Differentiators worth considering after P1

- **Memory dashboard & one-click tab discard**: make the "doesn't take 800 MB" promise visible.
- **Ad/tracker blocking built in** (no extension needed) with low overhead.
- **Profiles / containers** for work/personal/shopping isolation.
- **Command palette** + keyboard-first UI.
- **Vertical tabs / tab groups** for tab-heavy workflows.
- **Reproducible, signed builds** and transparent memory/perf benchmarks published per release.
- **Self-hostable encrypted sync** (later), **built-in screenshot/annotations**, **reader mode**.
