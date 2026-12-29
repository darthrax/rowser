# Feasibility study: a modern, fast, low-memory browser in Rust

**Status:** research complete, decision requested  
**Date:** 2026-12-29  
**Related:** [features.md](features.md) · [roadmap.md](roadmap.md) · [benchmarks.md](benchmarks.md)

## 1. Bottom line

The request has three requirements that pull against each other:

1. **Compatible with all modern web standards** (HTML, CSS, JavaScript, Web APIs).
2. **Media**: audio, video, streaming, downloads.
3. **Fast and lean**: not ~800 MB to render "Hello, world".

The compatibility requirement is the hard one. A browser engine is one of the largest pieces of
software most organisations ever attempt: a JavaScript engine, a CSS engine, layout, text shaping,
GPU painting, networking, storage, media pipelines, accessibility, security isolation, and
thousands of Web APIs. Chrome passes 95.2% of the ~1.17M Web Platform Tests subtests; even a
funded engine like Ladybird, after years of work and an alpha release in November 2026, is at
92.1%. Servo has been in development since 2012 and is at 76.7%, still pre-1.0.

**Verdict:**

- **Building a new engine from scratch to reach "all modern standards + media" is not feasible**
  for a small team in any useful timeframe. It is a multi-year, multi-team effort, and it is not
  what makes this project distinctive.
- **Building a fast, low-memory, genuinely modern browser *on top of Servo* is feasible now.**
  Servo is the only actively developed, embeddable, Rust-first web engine. It already provides
  HTML parsing, CSS (Stylo), parallel layout, WebRender compositing, SpiderMonkey JavaScript +
  WebAssembly, WebGL/WebGPU (experimental), networking, WebAudio, WebRTC (experimental), and
  GStreamer-backed audio/video playback. We would own the browser product: shell, UX, features,
  media packaging, memory policy, updates, and upstream fixes.
- **The 800 MB complaint is valid and fixable.** Our measurements on this machine, same 121-byte
  page, fresh profiles:

  | Browser | Mode | App PSS | Summed RSS | Processes | Notes |
  |---|---|---:|---:|---:|---|
  | Chrome 158 | headed, Xvfb | ~459 MiB | ~1.68 GiB | ~18 | Software GL; fresh profile |
  | Chrome 158 | headless=new | 391 MiB | 1.46 GiB | 17 | Software GL |
  | **Servo 0.9.0 nightly** | **headless, single process** | **88 MiB** | **156 MiB** | **1** | Rendered, screenshot verified |
  | **Servo 0.9.0 nightly** | **headless, `-M`** | **96 MiB** | **193 MiB** | **2** | Rendered, screenshot verified |
  | **Servo 0.9.0 nightly** | headed, Xvfb | ~181 MiB | ~248 MiB | 1 (+Xvfb) | Software GL inflates this |
  | Blitz browser | headed, Xvfb | ~116 MiB | ~182 MiB | 1 (+Xvfb) | No page JS; software Vulkan |

  PSS (Proportional Set Size) is the fairer "system memory impact" number; summed RSS overcounts
  shared pages and is closer to what `ps`/`top` show. Either way, **a Servo-based browser is in
  the ~90–180 MB class for an idle hello-world page instead of the ~400–500 MB (PSS) / 1.5+ GiB
  (summed RSS) class of Chrome.**
- **Two big gaps must be designed around**, not hand-waved:
  1. **Standards conformance**: Servo at 76.7% overall (CSS 53.8% in the WPT run snapshot) means
     real sites still break. Closing this is ongoing upstream work plus our own contributions.
  2. **Streaming and protected media**: Servo has no MSE (Media Source Extensions), no WebCodecs,
     and no EME/DRM (Widevine/PlayReady/FairPlay). Progressive `<video>`/`<audio>` works via
     GStreamer (verified), but YouTube/Twitch-style streaming, Netflix/Spotify-style DRM content,
     and "download"/offline protected content are **out of scope unless built upstream or
     licensed**. This is a product decision, not just an engineering task.

**Recommendation:** take the **Servo-based browser** path (Option B below), Linux first, with an
upstream-first policy for engine fixes and a hard memory budget enforced from day one. Do not
start a new engine from scratch; do not build the main product on Blitz or a system WebView.

---

## 2. What "modern web standards" really costs

- **WPT** (Web Platform Tests) is the shared conformance suite for HTML, CSS, DOM, editing, fetch,
  WebCrypto, SVG, shadow DOM, IndexedDB, WebAudio, CSP, etc. The current run has 1,170,267
  subtests. Snapshot from the public comparison page (2026-12-29):

  | Engine | WPT total | CSS | HTML | DOM | WASM | JS engine | Language / status |
  |---|---:|---:|---:|---:|---:|---|---|
  | Chrome 162 dev | 95.2% | 95.3% | 97.3% | 99.2% | 99.7% | V8 (C++) | C++, production |
  | Firefox 164 alpha | 89.8% | 85.6% | 93.3% | 97.1% | 99.4% | SpiderMonkey (C++) | C++/Rust, production |
  | Safari 259 preview | 88.7% | 90.0% | 93.9% | 96.8% | 99.3% | JavaScriptCore (C++) | C++/Objective-C++, production |
  | Ladybird alpha | 92.1% | 91.7% | 94.2% | 97.2% | 99.2% | LibJS (own, C++) | Mostly C++; parts moving to Rust |
  | **Servo 0.9.0** | **76.7%** | **53.8%** | **87.6%** | **96.3%** | **99.2%** | **SpiderMonkey (C++) via Rust bindings** | **Rust engine; embeddable; pre-1.0** |
  | Blitz (f6f1551) | 11.1% | 54.1% | 0.0% | 0.0% | 0.0% | None (experimental Boa hooks) | Rust HTML/CSS renderer |

  *Numbers are a live snapshot; subtest counts drift slightly day to day. WPT includes specs a
  given browser may deliberately not implement, so treat these as relative indicators, not a
  complete product scorecard. Servo's low CSS number is a real warning sign for layout/CSS-heavy
  sites and should be tracked per focus area.*

- **JavaScript** is its own decade-scale problem. V8, SpiderMonkey, and JavaScriptCore are
  millions of lines of heavily optimised C++ with JITs, GCs, and Wasm support. The Rust-native
  alternatives are promising but not production-grade for arbitrary web content:
  - **Boa**: "experimental" interpreter, ">90% of the latest ECMAScript specification", no
    production JIT or browser-grade hardening.
  - **Nova**: lightweight, embeddable Rust engine focused on memory and simplicity; early-stage.
  - **SpiderMonkey** (used by Servo and Firefox) gives full modern JS + WebAssembly and is
    battle-tested. Using it means the engine is **mostly Rust, not 100% Rust**.
  - **V8** via `rusty_v8` is also possible, but brings Chrome-class binary size/memory and a
    huge C++ dependency; it does not serve the low-memory goal.
- **APIs are the long tail**: forms and validation, selection/editing/IME, Shadow DOM and custom
  elements, modules and import maps, Workers/Service Workers, IndexedDB/Cache, WebSocket,
  WebRTC, WebAudio, Canvas2D, WebGL/WebGL2/WebGPU, SVG, MathML, accessibility, permissions,
  notifications, WebAuthn, etc. Each is specified in detail and has WPT subtests. This is where
  years go.

**Implication:** "compatible with all modern web standards" cannot be a v1 checkbox for any new
browser. It has to be a trajectory: pass real-site smoke tests, raise WPT coverage, fix top-site
breakage continuously, and be honest about gaps.

---

## 3. Why browsers use 800 MB (and what we can do about it)

Chromium's memory footprint is the price of its architecture choices:

- **Process-per-site isolation** creates many OS processes (browser, GPU, network, audio,
  utility, renderers, zygotes, crash handlers). Each process carries its own allocator arenas,
  stacks, loaded libraries, and copies of some data.
- **Per-renderer overhead**: V8 isolate + JIT code, Blink, Skia caches, compositor resources.
- **GPU process and command buffers**: software rendering under Xvfb/SwiftShader inflates this
  further in our test; on real GPUs it is still significant.
- **Background services**: updater, safe-browsing, metrics, extensions, etc.
- Shared memory is counted multiple times by summed RSS, which is why our Chrome run shows
  ~1.7 GiB summed RSS while PSS is ~459 MiB.

A lean browser can make different default trade-offs:

- **One renderer process** (Servo has a single renderer per browser instance) and a small number
  of content processes.
- **Single content process by default** for low memory, with multiprocess/site isolation
  available and enabled where it matters. Servo's `--multiprocess` (`-M`) runs each script thread
  in its own content process; real site isolation and sandbox verification still need work.
- **Discard/freeze background tabs**, cap image/decode caches, share decoded resources, and use
  one media pipeline per active media element.
- **A small shell** (winit + egui-style UI, no bundled web stack for the browser chrome).
- **Aggressive build profile**: LTO, `codegen-units=1`, strip, no shipped devtools in release
  unless needed; measure binary and RSS after every change.

Our Servo numbers already show 5× lower PSS than Chrome on hello-world. **Do not expect to stay
at 90 MB on real sites**: a loaded web app is dominated by the site's own JS heap, DOM, images,
and media buffers. The realistic promise is "3–5× lower baseline memory and much smaller idle
footprint", not "the whole browser stays under 100 MB on Gmail".

---

## 4. The engine landscape (December 2026)

### 4.1 Servo — the leading Rust-first embeddable engine

- **What it is:** a web browser engine written in Rust (MPL-2.0), governed as a project of Linux
  Foundation Europe. It has been in development since 2012 and has had a run of monthly releases;
  **0.9.0** shipped 2026-12-11 with 585 commits from 67 contributors since 0.8.0.
- **What it already has (highlights from the 0.9.0 cycle):**
  - HTML5 parsing (`html5ever`), CSS parsing/cascade (Stylo), parallel layout, WebRender GPU
    compositing, SpiderMonkey JS + WebAssembly, DOM/events, forms and validation, popovers and
    dialogs, `contenteditable` progress, accessibility progress, parallel layout/writing modes
    and aspect-ratio work, IndexedDB, Service Workers (behind prefs), WebGL/GL2 and WebGPU
    (behind prefs), WebAudio, WebRTC (behind prefs), WebXR on Windows.
  - **Media:** `HTMLMediaElement` audio/video through **GStreamer** on desktop (webm/VP8/VP9,
    Opus/Vorbis confirmed available on this machine; H.264/AAC depend on installed GStreamer
    plugins and codec licensing). Captions (`<track>` WebVTT) render.
  - **Embedding:** the `servo` crate (`libservo`) plus a 194-line `winit_minimal` example; the
    `servoshell` reference browser is a ~13k-LOC Rust app using winit + egui and already provides
    tabs, URL bar, navigation, and an experimental-features toggle.
  - **Tooling:** devtools server (Firefox Remote Debugging Protocol–compatible), WebDriver
    server, headless mode with screenshots, C API, Android embedder, LTS branches (new branch
    every 6 months, 9 months of security fixes, best-effort).
- **Measured memory (ours):** 88 MiB PSS headless single-process; 96 MiB PSS with multiprocess;
  ~181 MiB PSS headed under software GL (inflated; real GPU should be lower). Vendor-reported
  Speedometer 3.1 memory improved from 2,833 MB average / 4,883 MB peak in 0.6.0 to 1,063 MB
  average / 1,255 MB peak in 0.9.0.
- **What it lacks / risks:**
  - **No MSE (Media Source Extensions), no EME/DRM, no WebCodecs** in the main tree as of
    2026-12-29. This blocks most adaptive streaming and all protected playback.
  - **WPT 76.7%** overall (CSS 54% snapshot) — real sites still break; expects years of bug
    fixing.
  - **No 1.0**, public API still evolving; embedders are advised to track LTS or expect churn.
    Documentation for embedders is "sparse" and "work in progress".
  - Desktop defaults to **single process** in the nightly `servoshell`; multiprocess exists but
    sandbox/site isolation needs validation and hardening before showing it to untrusted content.
  - Media playback depends on **GStreamer** libraries/plugins on all desktop platforms (mach
    bundles/points to builds); codecs and hardware decode require packaging and legal review.
  - Browser-shell features (history, bookmarks, downloads, settings, profiles, password manager,
    ad blocking, session restore, updater) are not provided by Servo.
- **Ecosystem:** `tauri-runtime-verso` (Tauri custom runtime), `servo-gtk` (GTK4 widget), and
  forks of servoshell are the existing embedding patterns. Verso, a Servo-based browser, was
  **archived in October 2025** due to lack of manpower to track Servo — a warning about shell
  maintenance cost and API churn.

### 4.2 Blitz — a modular HTML/CSS renderer, not a full browser

- **What it is:** Dioxus Labs' Rust HTML/CSS rendering engine (Apache-2.0/MIT; `stylo_taffy`
  additionally MPL-2.0). Uses Stylo (CSS), Taffy (layout), Parley (text), html5ever (HTML),
  Vello/anyrender (painting). Ships a small browser UI and Dioxus Native integration; the Linux
  x86_64 AppImage is **16.6 MB**.
- **Status:** beta; the project explicitly says it does **not** want to support all browser
  features (no WebRTC, WebSockets, localStorage, etc. by default). No page JavaScript engine;
  experimental Boa-based scripting hooks are on the roadmap. **WPT 11.1%** (CSS 54.1%, SVG 37.1%;
  HTML/DOM/WASM 0%).
- **Our measurement:** headed under Xvfb, software Vulkan, rendering hello world: **~116 MiB PSS,
  ~182 MiB RSS** (smaller than Chrome, similar to Servo headless, slower/heavier than Servo
  headless on this test).
- **Verdict:** excellent for embedded app UIs, a lightweight document/HTML viewer, or a future
  "lite/no-JS mode". **Not viable as the main engine** for a general modern browser.

### 4.3 Ladybird — proof that new engines take years (and not Rust-first)

- Independent engine, alpha since 2026-11-23 for macOS/Linux, backed by a non-profit. Built from
  scratch in C++ (LibWeb/LibJS) with some components moving to Rust (style/layout work in 2026).
- Impressive: **WPT 92.1%**, own JIT, new Wasm engine, WebRTC, WebAuthn, hardware video decode,
  multi-threaded layout, tiled compositor, memory-reduction work. Still reports thousands of
  broken sites/crashes and explicitly "a browser, and nothing else" (not an embeddable engine).
- **Verdict:** not a path to a Rust-first embeddable product. It is the best evidence that a
  funded, focused team can reach alpha in ~4 years from scratch — and still not match Chrome.

### 4.4 System WebViews (not an engine of our own)

- `wry`/`tao` (Tauri) or native bindings to **WebKitGTK** (Linux), **WebView2** (Windows),
  **WKWebView** (macOS/iOS).
- Fastest route to a shippable "browser" with excellent compatibility and media/DRM handling by
  the platform (WebView2 has Widevine; WKWebView has FairPlay; WebKitGTK has GStreamer media).
- But: not a Rust engine, platform-inconsistent rendering/features, limited control over memory
  and process model, and on Linux the WebKitGTK multi-process stack is still heavier than a
  lean Servo shell. Reasonable fallback if speed-to-market matters more than owning the engine.

### 4.5 JavaScript engine options

| Engine | Language | Strength | Fit for us |
|---|---|---|---|
| SpiderMonkey | C++ (used from Rust in Servo) | Full ES + Wasm, JIT, production-hardened | **Chosen via Servo** |
| V8 | C++ | Fastest/most compatible; huge | Adds Chrome-class size/memory; not aligned |
| JavaScriptCore | C++ | Fast, mature | Weak Rust embedding story |
| Boa | Rust | ~90%+ of latest ECMAScript, embeddable, interpreter | Experimental; okay for simple scripting, not arbitrary sites |
| Nova | Rust | Lightweight, memory-focused, early | Not ready |
| QuickJS (-ng) | C (via Rust bindings) | Tiny, ES2023-ish, no JIT | Good for embedded scripting, not a full browser |

### 4.6 Media and DRM realities

- **Progressive playback** (`<audio>`, `<video>`, captions, WebAudio) is achievable now through
  Servo + GStreamer. We verified a VP8 + Opus WebM rendering in the 0.9.0 nightly.
- **Codecs**: VP8/VP9/AV1/Opus/Vorbis are royalty-free-ish and ship in GStreamer plugins
  (`good`/`bad`/`libav` builds vary). **H.264/AAC** require codec implementations and patent
  licensing; hardware decode uses VA-API (Linux), VideoToolbox (macOS), Media Foundation/DXVA
  (Windows), or platform decoders. Bundle or require system GStreamer plugins and get legal
  review before shipping codecs.
- **Streaming**: YouTube, Twitch, most video sites rely on **MSE** (and often WebCodecs now).
  Servo has neither → not supported in v1; implementing MSE on top of GStreamer is a substantial
  upstream project.
- **DRM / "DLC" content**: Netflix, Spotify, Disney+, paid downloads use **EME** + a CDM
  (Widevine, PlayReady, FairPlay). CDMs are proprietary and require commercial licences;
  open-source browsers cannot simply bundle them. **Default: out of scope**; only revisit with a
  licensing/business decision.
- **Plain downloads** (files served over HTTP) are ordinary networking/browser-shell work and are
  in scope.

---

## 5. Why not build the engine from scratch?

Think of it as a multi-year programme, not a faster way to a small browser:

- **Scale**: Web Platform Tests alone are >1.17M subtests. Chromium and Gecko are tens of
  millions of lines with 15+ years of accumulated fixes, fuzzing, and web-compat whack-a-mole.
  Even the best-funded new engine (Ladybird) took years to reach an alpha at 92% WPT and still
  has thousands of broken-site reports in its first week.
- **The hard parts are integration**: Rust already has world-class pieces — `html5ever` (HTML),
  `stylo`/`selectors`/`cssparser` (CSS), `taffy` (box layout), `parley`/`harfrust`/`swash`
  (text), `wgpu`/`vello`/`webrender` (rendering), `hyper`/`quinn`/`rustls` (network),
  `gstreamer-rs`/`symphonia` (media), `accesskit` (accessibility), `rusqlite` (storage). Blitz
  proves you can get basic HTML/CSS painting quickly. But the **browser** is the DOM, event loop,
  Web IDL bindings, security model, editing, forms, storage, networking policy, workers,
  accessibility, media, and tens of thousands of edge cases. Assembling components is the
  relatively easy part; conformance and security are the decade.
- **JavaScript**: you cannot ship a general-purpose browser today on Boa/Nova; you would need a
  production JIT engine plus millions of lines of Web IDL/Web API glue around it. Using
  SpiderMonkey gets you the JS/Wasm half for free — but then you have effectively re-derived
  Servo's architecture anyway.
- **Security**: a browser parses hostile input by design. Defense in depth (site isolation,
  sandboxing, fuzzing, rapid updates, incident response) is a permanent obligation. A young
  from-scratch engine cannot credibly offer this for arbitrary web content in the near term.
- **When from-scratch is reasonable:** a deliberate learning/research project, or a deliberately
  limited engine (no JS or a small JS subset, a fixed class of trusted documents). Those are
  interesting, but they do not meet the stated "all modern web standards + media" goal.

---

## 6. Options considered

| Option | Engine | Time to usable browser | Standards / media | Memory | Control / Rust | Verdict |
|---|---|---|---|---|---|---|
| **A. From scratch** | our own | Years; needs a team | Lowest initially; JS engine is a project of its own | Best potential | Total | **Reject** for stated goals |
| **B. Servo-based shell** | Servo (`libservo`) | Weeks for prototype; months to alpha | Strong engine base; WPT 76.7%; no MSE/EME/WebCodecs; progressive media works | **Best measured**: 88–96 MiB headless, ~181 MiB headed (software GL) | High for product; engine Rust + SpiderMonkey C++; upstream work needed | **Recommend** |
| **C. Blitz-based** | Blitz (Stylo/Taffy/Vello) | Very fast to render | HTML/CSS only; no page JS; 11.1% WPT; no media/API stack | Good (~116 MiB PSS headed in our test) | High; engine Rust; tiny binary | Not for general browser; useful for lite/embedded mode |
| **D. System WebView** | WebKitGTK / WebView2 / WKWebView via `wry` | Fastest product | Best compatibility + media + DRM by platform | Medium (platform-dependent; measure) | Low engine control; not Rust engine | Fallback if speed to market is priority |
| **E. Contribute to Ladybird / other** | Ladybird (C++/Rust) | N/A — not our product | Strongest new-engine conformance | Unknown | Low; not Rust-first; browser-only | Not aligned with product goal |

### Why Option B wins

1. **It directly addresses the user's pain**: we measured a Servo-based browser at ~1/5 Chrome's
   PSS on hello-world, with one process instead of ~18.
2. **It is a real engine, not a toy**: SpiderMonkey JS + Wasm, Stylo CSS, Servo layout, WebRender
   produce genuinely modern pages; the 0.9.0 cycle added popovers, dialogs, form validation,
   Google Docs (experimental), WebGPU, accessibility progress.
3. **The missing parts are shell/product work we can do**: tabs, history, bookmarks, downloads,
   session restore, profiles, settings, ad-blocking, UI, packaging, updating, memory budgets.
4. **We stay honest about engine limits**: contribute upstream fixes (WPT/CSS/layout, memory,
   media) and track conformance; MSE/DRM decisions are explicit.
5. **Rust-first**: the engine, layout, CSS, rendering, networking, shell, storage are Rust or
   Rust-accessible; the main non-Rust core is SpiderMonkey and GStreamer, which is unavoidable
   for a compatible product.

---

## 7. Recommended architecture (Option B)

### 7.1 Shape

```mermaid
flowchart LR
    subgraph Embedder["rowser process (embedder)"]
        UI["Browser UI<br/>winit + egui (tabs, omnibox, panels)"]
        Core["rowser-core<br/>commands, session, history, downloads"]
        Store["rowser-storage<br/>SQLite: history, bookmarks, settings"]
        Renderer["Servo renderer (WebRender)<br/>GPU compositing, input"]
        Net["Servo networking<br/>HTTP/2, TLS, cookies, cache"]
        Media["Media backend<br/>GStreamer"]
        Block["Content blocking<br/>adblock-rust filters"]
    end

    subgraph Content["Web content process(es) — enable multiprocess/sandbox where available"]
        Script["Script thread<br/>DOM + SpiderMonkey JS/Wasm"]
        Layout["Style + layout<br/>Stylo + Servo layout"]
    end

    UI --> Core
    Core --> Store
    Core --> Renderer
    Core --> Net
    Core --> Media
    Net --> Block
    Renderer <--> Script
    Script --> Layout --> Renderer
    Script --> Media
```

*Servo currently keeps the renderer in the embedder process and runs script threads in content
processes only when multiprocess mode is enabled. The nightly desktop servoshell we measured ran
single-process by default; `-M` enabled two processes. Site isolation + sandbox are hardening
work, not a solved default.*

### 7.2 Proposed workspace layout

| Crate / area | Responsibility | Notes |
|---|---|---|
| `rowser-app` | Binary entry point, winit event loop, windowing, OS lifecycle | Fork/adapt `ports/servoshell` (winit + egui) as the fastest reference |
| `rowser-ui` | Tab strip, omnibox, toolbar, menus, panels (history/bookmarks/downloads/settings), themes | Start with egui; keep it small and testable; can replace with a custom renderer later |
| `rowser-core` | Tab/webview manager, navigation, session restore, command dispatch, keyboard shortcuts, permissions, downloads state | Owns `servo::Servo`, `WebView`s, delegates |
| `rowser-storage` | SQLite (rusqlite) for history, bookmarks, downloads, settings, profiles; JSON prefs | ULIDs for IDs; migrations; WAL |
| `rowser-net` | Extensions around Servo net: ad/tracker blocking, custom headers, proxy/DoH, site data clearing | Feed filtered URLs into Servo's network layer; keep policy code separate |
| `rowser-media` | GStreamer plugin/codec discovery & packaging, media keys/MediaSession integration, PiP | Reuse `servo-media-gstreamer`; later upstream MSE/WebCodecs work |
| `rowser-platform` | Clipboard, file dialogs, notifications, keyring, updater, crash reporting, sandbox launcher | Linux first (Wayland/X11), then macOS/Windows |
| `rowser-devtools` | Servo devtools bridge, WebDriver/automation harness, `about:memory` | Release builds can disable devtools feature to shrink binary |
| `servo` (upstream) | Engine: DOM, CSS, layout, rendering, JS, networking, media | Depend on LTS branch (6-month cadence, 9-month support) or pinned monthly release; contribute fixes upstream |

### 7.3 Embedding: what it takes

- Servo's `servo` crate exposes `ServoBuilder`, `WebView`, `WebViewBuilder`,
  `WindowRenderingContext`, delegates for input/events, and `WebViewDelegate` callbacks. The
  upstream `components/servo/examples/winit_minimal.rs` is ~194 lines for a single window/webview.
- The reference `servoshell` already implements desktop windows, tabs, URL bar, keyboard/mouse
  input, IME hooks, gamepad/WebXR hooks, dialogs, headless screenshots. Forking it is the
  pragmatic way to reach a working browser shell quickly; we then split/clean modules and add
  product features behind our own crates.
- **API churn is the main cost**: embedders should track the LTS branch (or pin a monthly
  release) and budget migration time. Prefer thin wrappers in `rowser-core` so Servo API changes
  touch one layer.

### 7.4 Memory budget and tactics

| State | Target (PSS) | Measured today | Tactics |
|---|---:|---:|---|
| Hello world, no window (headless) | ≤ 100 MiB | **88–96 MiB** | Keep single process; no devtools; strip/LTO; lazy init |
| Hello world, window open (real GPU) | ≤ 150 MiB | ~181 MiB with software GL (target to re-measure on real GPU) | Lean UI, avoid software fallback in production, shared renderer |
| Light page, 5 tabs | ≤ 400 MiB | to measure | Shared content process by default; discard hidden tabs |
| Typical browsing, 20 tabs | ≤ 1.5 GiB | to measure | Tab discard (on timeout/low memory), freeze background timers, image cache bounds |
| Heavy web app tab | site-dependent (0.5–1.5 GiB) | to measure | Per-tab memory report (`about:memory`), kill/discard page, blocker |

- Startup/build: LTO, `codegen-units=1`, strip symbols, `opt-level` tuned by measurement, no
  debug-info in release, drop unused Servo features (`devtools` optional), `bundled` resources as
  appropriate. Measure binary size and RSS in CI.
- Prefer one content process + shared renderer by default on desktop; enable multiprocess (`-M`)
  for untrusted/multi-site sessions once sandboxing is verified. Site isolation ideally per
  origin, which requires upstream work.
- Tab lifecycle: background timers throttled, hidden tabs frozen, LRU discard with reload on
  return; never discard tabs playing audio, holding form data, or pinned by user.
- Content blocking (ads/trackers) is both a privacy feature and a memory/CPU win.

### 7.5 Media plan

1. **Phase 1:** ship progressive `<audio>`/`<video>` with GStreamer; verify VP8/VP9/AV1 + Opus/
   Vorbis; captions; media controls; fullscreen; MediaSession/media keys; test local media and
   simple HTML5 video sites. Package/bundle required GStreamer plugins per platform; document
   codec support.
2. **Phase 2:** add widely used codecs (H.264/AAC) with legal review and platform decoders:
   VA-API on Linux (plus software fallback), VideoToolbox on macOS, Media Foundation/DXVA on
   Windows; WebAudio completion; WebRTC (experimental in Servo); Picture-in-Picture; hardware
   decode validation.
3. **Phase 3 (upstream-gated, large):** MSE for adaptive streaming (YouTube/Twitch), WebCodecs,
   HLS/DASH via MSE; measure on real sites. This is engine work, not shell work; budget
   accordingly or sponsor upstream work.
4. **Out of scope by default:** EME/DRM (Netflix/Spotify/paid downloads). Only reconsider with a
   CDM licence and a clear product case.

### 7.6 Security & privacy plan

- Treat the engine as young: do not market rowser as a secure daily driver until multiprocess,
  sandboxing, site isolation, fuzzing, and an update pipeline are in place. Servo's own download
  page currently warns "Please don't log into your bank with Servo just yet!"
- Enable/validate Linux sandboxing (`-S`, seccomp/namespace work) and content process isolation;
  default to the safest configuration that still meets the memory budget.
- Keep attack surface small in the shell (no eval, no remote content inside UI, typed command
  boundary); validate all external input; secrets in OS keyring only; structured logs without
  PII/secrets; permission prompts per origin.
- Safety features to ship early: HTTPS-only mode, mixed-content blocking (inherited), cookie/
  tracker controls, blocklists, clear-site-data, private windows/profiles, CSP enforcement
  (inherited), download safety checks (extension/MIME warnings; optional local blocklist).
- Process: signed releases, auto-updates with rollback, fuzzing targets for parsers/IPC, WPT +
  site smoke CI, coordinated vulnerability disclosure, no secrets in repo/build logs.

### 7.7 Licensing and legal

- **Servo**: MPL-2.0 (file-level copyleft). Distributing binaries requires making the source of
  modified MPL files available; our own crates can be MPL-2.0-compatible (Apache/MIT is fine for
  our code as long as MPL obligations for Servo files are met). Keep upstream patches in a
  public fork to make compliance and upstreaming easy.
- **SpiderMonkey**: MPL-2.0 (via Servo); **GStreamer**: LGPL-2.1+ (dynamically linking is fine;
  bundling plugins requires care). **Blitz** (if used for anything): Apache/MIT (+MPL for
  stylo_taffy).
- **Codecs**: H.264/AAC patent licensing (e.g. Via LA pools) and GStreamer plugin licences vary;
  get counsel before shipping codec binaries. Prefer royalty-free codecs (VP8/VP9/AV1, Opus,
  Vorbis) for the default open build.
- **DRM**: Widevine/PlayReady/FairPlay require proprietary licences and NDAs; do not bundle.
- **Name/trademark**: pick a distinct product name; don't imply endorsement by the Servo project
  or Mozilla; follow the Servo trademark policy when referring to it.

---

## 8. Capability gaps to plan around

| Gap (Dec 2026) | Impact | Plan |
|---|---|---|
| Servo WPT 76.7%; CSS ~54% snapshot; real-site breakage | Some sites render wrong/fail | Track top-site smoke suite; contribute CSS/layout/DOM fixes upstream; triage weekly |
| No MSE | YouTube/Twitch/adaptive streaming don't play | Upstream project (GStreamer-based MSE) or explicit deferral; test progressive video sites meanwhile |
| No EME/DRM | Netflix/Spotify/paid protected content fail | Out of scope unless licensed; state clearly in product docs |
| No WebCodecs | Some video conferencing/streaming tools fail | Defer; revisit alongside MSE upstream |
| Media relies on GStreamer + plugins; H.264/AAC not present by default here | Codec/site failures on fresh installs | Bundle/install plugin set; platform hardware decoders; legal review; document codec matrix |
| WPT HTML/DOM gaps, editing/IME, forms edge cases | Editor/forms bugs | Upstream fixes; top-site smoke tests; IME test lab |
| Embedding API unstable, pre-1.0 | Upgrade churn | Track LTS branch (6-month cadence, 9-month support); thin abstraction layer; budget upgrade time |
| Multiprocess/sandbox/site isolation not default | Security risk for untrusted sites | Enable `-M` where viable; validate `-S` sandbox; upstream site-isolation work; don't claim bank-ready |
| Service Workers, WebRTC, WebGL2, WebGPU behind prefs/flags | Feature-dependent sites fail | Enable/test per-site as they mature; expose experimental toggle; contribute |
| Shell/product features absent | Not a usable browser yet | Build in Option B: tabs, omnibox, history, bookmarks, downloads, sessions, settings, blocker, updater |
| WebAuthn/passkeys, payments, notifications, etc. | Login/payment flows may fail | Verify engine support; pick highest-value APIs for roadmap; otherwise clarify limitations |
| WebExtensions | No extension ecosystem | Not in v1; built-in ad/tracker blocking and userscripts (later) instead |

---

## 9. Risks and mitigations

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Engine API churn breaks our shell on upgrade | High | Medium | Pin LTS/monthly release; isolate the `servo` dependency behind a thin façade in `rowser-core`; budget migration sprints; upstream patches |
| Too many sites break → users can't switch | High initially | High | Pick a realistic early audience; automated top-site smoke suite; rapid upstream fixes; experimental feature toggle; clear compatibility notes |
| Media/DRM expectations exceed what we can deliver | Medium | High | Set expectations early; progressive media works; MSE is a roadmap item; DRM explicitly out of scope unless licensed |
| Security incident in a young engine | Medium | High | Sandbox/multiprocess, fuzzing, bug bounty (later), fast updates, coordinated disclosure; don't position as high-security browser until audited |
| Memory/perf regressions as features pile up | Medium | Medium | CI budgets and benchmark harness from day one; PSS regression gate on PRs; profile before optimizing |
| Shell scope creep (extensions, sync, mobile, AI features…) | High | Medium | Strict tiered roadmap (see features.md); explicit non-goals; ship vertical slices |
| Upstream fixes too slow → fork divergence | Medium | Medium | Upstream-first policy; keep fork surface small; sponsor/contribute maintainers; consider funded upstream work for MSE |
| GStreamer bundling/codec licensing problems | Medium | Medium | Legal review; royalty-free defaults; platform codecs; clear plugin packaging |
| Bus factor / funding | High | High | Open development, documented architecture, CI, small contributor-friendly issues; LTS upstream support |
| Trademark/licensing compliance | Low | Medium | MPL compliance workflow; distinct name; licence notices; legal review before release |

---

## 10. Realistic timeline (small team, see roadmap.md for detail)

- **Phase 0 — proof (1–2 weeks):** fork servoshell; rebranded shell; memory benchmark in CI;
  verify build/run on real Wayland+GPU; media smoke test; issue list for upstream.
- **Phase 1 — alpha shell, Linux (2–4 months):** tabs, omnibox, history, bookmarks, downloads,
  find-in-page, zoom, private window, session restore, settings, blocker, tab discarding,
  packaging (AppImage/deb), updates; persistent 90–150 MiB hello-world budget; known-sites
  compatibility list.
- **Phase 2 — public alpha, cross-platform (6–9 months):** macOS/Windows ports, polish, media
  codecs (H.264/AAC + hardware decode where legal), accessibility, devtools, crash reporting,
  auto-update, WPT/top-site dashboards, upstream contributions (CSS/layout/WPT).
- **Phase 3 — beta / 1.0 candidate (12–24 months, gated on upstream):** MSE/streaming (if
  pursued), sandbox/site isolation hardening, security audit, conformance targets, stable API.
  **Full "all modern standards + DRM" parity is not promised**; it is tracked as a long-term
  programme.

For a solo part-time developer, multiply the wall-clock times by ~2–4× and expect the scope to
be "a lean Servo browser for Linux" rather than a Chrome replacement.

---

## 11. Next steps (Phase 0, concrete)

1. **Get approval on direction** (see §12 open decisions).
2. Fork `ports/servoshell` into our workspace (or depend on `servo` crate using the
   `winit_minimal` example) and build a first `rowser` binary that opens a window, loads a URL,
   and passes the memory benchmark.
3. Add `bench/` harness to CI (headless PSS/RSS/screenshot + headed under Xvfb) with regression
   thresholds.
4. Build a top-site smoke-test list (curl/WebDriver driven) and a WPT dashboard for Servo
   focus areas (CSS, HTML, DOM, media) to prioritize upstream fixes.
5. Package GStreamer runtime and run the media matrix (VP8/VP9/AV1/Opus/Vorbis; add H.264/AAC
   after legal review); test YouTube/Twitch to document the MSE gap precisely.
6. Write the first product spec from `features.md` P0 items and design the UI/state model.
7. File/track upstream Servo issues for the concrete blockers we hit (embedding ergonomics,
   sandbox/multiprocess, MSE/WebCodecs, top-site CSS/DOM failures).

## 12. Open decisions for the user

1. **Approach:** Servo-based browser (recommended) / system WebView wrapper for speed-to-market /
   Blitz-based lite renderer / from-scratch research project?
2. **DRM & streaming:** is protected playback (Netflix/Spotify/paid content) a must-have? If yes,
   we must re-evaluate scope (licensing/partnership or Chromium-based engine); if no, we document
   the limitation and focus on progressive media + later MSE.
3. **Target platforms and order:** Linux first (Wayland/X11), then Windows/macOS? Android later?
4. **Product emphasis:** memory/startup speed, compatibility, privacy/blocking, or UI polish —
   which one wins when they conflict? (Affects defaults like multiprocess/sandbox.)
5. **Resources/timeline:** hobby/solo vs funded small team; how much time per week; is upstream
   contribution part of the plan?
6. **UI stack:** start with egui inside winit (fast, small, like servoshell) or a more polished
   toolkit later? (Recommend egui first.)

---

## Appendix A — Sources (accessed 2026-12-29)

- Servo 0.9.0 release post (2026-12-11): <https://servo.org/blog/2026/12/11/servo-0.9.0-release/>
- Servo download page (nightly builds; GStreamer note): <https://servo.org/download/>
- Servo Book — embedding overview: <https://book.servo.org/embedding/overview.html>
- Servo Book — LTS releases: <https://book.servo.org/embedding/lts-release.html>
- Servo Book — architecture: <https://book.servo.org/design-documentation/architecture.html>
- Servo Book — project structure: <https://book.servo.org/design-documentation/project-structure.html>
- Servo Book — building on Linux (deps incl. GStreamer): <https://book.servo.org/building/linux.html>
- Servo repository (`components/servo/examples/winit_minimal.rs`, `components/config/prefs.rs`,
  `components/media/backends/*`, `ports/servoshell`): <https://github.com/servo/servo>
- Blitz repository (README, goals, status): <https://github.com/DioxusLabs/blitz>
- Blitz status page: <https://blitz.is/status> · roadmap: <https://blitz.is/roadmap> ·
  downloads: <https://blitz.is/downloads> · WPT comparison: <https://blitz.is/wpt>
- Ladybird site and November 2026 update (alpha):
  <https://ladybird.org/> · <https://ladybird.org/newsletter/2026-11-30/>
- Verso browser repository (archived 2025-10-08): <https://github.com/versotile-org/verso>
- Boa JS engine README: <https://github.com/boa-dev/boa>
- Nova JS engine README: <https://github.com/trynova/nova>

## Appendix B — Measured artifacts

Screenshots and raw measurement methods are in [benchmarks.md](benchmarks.md). Quick summary:
Servo 0.9.0 nightly (2026-12-28) rendered the hello page and a VP8+Opus WebM video; Blitz
(0e70ecc) rendered the hello page; both had screenshots taken under Xvfb (software rendering) to
keep the comparison with Chrome consistent. Full caveats are in the benchmark document.
