# Decision register (locked defaults)

Consequential choices for the from-scratch browser, locked **before** the Relay starts so the
automated legs never need to ask a human. A leg that hits an ambiguity not covered here follows the
**default rule** in [from-scratch-plan.md §3](from-scratch-plan.md): pick the simplest approach that
passes the gate, append a new entry here, and continue. Human changes to the goal or scope belong in
the charter, not here.

| # | Decision | Choice | Reason / fallback |
|---|---|---|---|
| D1 | Engine origin | **From scratch in Rust.** No Servo, WebKit, Chromium, Gecko, or system WebView. | Human-mandated (2026-12-29). Supersedes the Servo-embedding recommendation in feasibility.md. |
| D2 | Dependency policy | Three tiers: **A** OS/infra crates allowed (winit, wgpu, rustls, hyper, rusqlite, image/audio decode); **B** semantic-free helpers allowed; **C** browser-engine semantics (HTML/CSS/DOM/layout/style/events/script-glue/renderer/shell) must be our code. | "From the ground up" applies to the engine; reinventing TLS or a window system is waste. |
| D3 | JavaScript engine | **Vendor a Rust JS crate (default: Boa)** behind a `rowser-script` seam; we own all Web IDL bindings/timers/DOM bridging. A from-scratch JIT JS engine is a separate multi-year track and out of v1 scope. | A 3B-active local model cannot write a production JIT engine; interpreter-grade JS meets the barebones floor. Swap path preserved. |
| D4 | Rendering | **wgpu** (Vulkan/Metal/GL) + **CPU rasterizer fallback** for headless/CI and software-only machines. | One renderer across all OSes; deterministic screenshot diffs in CI. |
| D5 | Windowing/input | **winit** on Linux (X11/Wayland), macOS, Windows. | Mature, cross-platform, pure Rust. |
| D6 | Text | System fonts + `@font-face`; shaping via a Rust shaper crate (Tier A); our line-breaking/bidi layout. Basic RTL. | Full typography (perfect shaping, complex scripts) is tier-2 polish, not the floor. |
| D7 | Images | PNG/JPEG/GIF/WebP via Rust decoder crates + our cache; inline SVG basic shapes/text. AVIF tier-2. | Decoders are infrastructure, not engine semantics. |
| D8 | Audio | cpal + pure-Rust decoders (WAV/FLAC/MP3/Ogg/Opus). | Pure Rust, no GStreamer dependency. |
| D9 | Video | v1 floor: WebM VP8/VP9 + Opus/Vorbis where a Rust decoder exists; MP4/H.264/AAC and hardware decode **deferred** (licensing). Video is best-effort in v1. | H.264 needs licensed decoders; not compatible with "fully automated, no human." |
| D10 | Storage | **rusqlite (SQLite)** for history/bookmarks/downloads/settings; JSON for prefs. ULIDs for ids. | Boring, portable, cross-arch. |
| D11 | Networking | hyper/reqwest + rustls; HTTP/1.1 + HTTP/2; gzip/br/deflate; in-memory cache v1. HTTP/3/QUIC tier-2. | Standard stack; cache-to-disk later. |
| D12 | Platforms | **Tier 1:** Linux/macOS/Windows × x86_64/aarch64. **Tier 2 experimental:** riscv64-linux, wasm32 (build-only). Mobile out. | "All OSes/architectures" is met for mainstream targets; exotic archs are best-effort. |
| D13 | JS expectation | Interpreter-grade JS acceptable for the barebones floor; heavy SPAs best-effort; JIT is a later workstream. | Honest scope; matches D3. |
| D14 | Automation | **Zero-human.** Legs decide via this register + default rule; commit locally; **no push** unless the human asks; stall policy = stop visibly after 2 failed attempts on the same gate or a hard blocker. | "Done without me," with an honest escape valve. |
| D15 | Leg granularity | One gate-visible slice per leg (module + tests), TDD red→green, small context. Budget cap ~1,500 legs. | Small model + fresh contexts; verified slices, not micro-edits. |
| D16 | Model | `5060TI/Qwen4-35B-A3B`, thinking level inherited (xhigh/max). Tokens free. | Human-mandated provider/model. |
| D17 | Name | Working repo name `rowser`; final product name deferred to the human (trademark check before release). | Avoid trademark collisions now. |
| D18 | License | Our code: Apache-2.0 OR MIT (human picks at first release). Vendor crates keep their licenses; **no GPL** dependencies. | Permissive + clean supply chain. |
| D19 | UI toolkit | Start with a minimal winit/egui-style shell; replace with a polished renderer later. | Speed to a working browser first. |
| D20 | Parity gates | Pinned WPT subset ≥90% (html/css/dom) + site-smoke ≥80% + verify.sh green = "done." | Testable finish line; see from-scratch-plan.md §1. |
| D21 | Phase 0 accounting | Phase 0 exit ("gate runs and passes on an empty window") is met at `45a3456`; the remaining §5 harness items close **before** Phase 1 engine work where they are engine-independent: site-smoke harness lands in leg 3. The WPT-subset harness and headless screenshot diffing measure engine output and are deferred until the engine exists; the tier-1 CI matrix stub is deferred to Phase 6, where tier-1 builds become meaningful (CI is manual-only and cannot be verified locally). | Default rule: simplest approach that passes the gate; the parity gates (§1/D20) need these harnesses, so building them early is gate-visible work, not speculation. |
| D22 | Site-smoke v0 semantics | v0 (`rowser-smoke`, leg 3) validates the **app lifecycle** per fixture slot (bounded spawn, clean exit) over a local, network-free fixture suite (`fixtures/site-smoke/*.html`). Content checks (render vs. reference, navigation, input) attach in Phase 1/2 as the engine lands; the ≥80% gate applies once content checks exist. The WPT subset stays unpinned until the engine can run it (pinning web-platform-tests is a multi-GB download needing human network approval). | Honest incrementalism: the suite skeleton and fixtures are durable assets; no engine semantics are faked. |
| D23 | Software-raster pixel model | `rowser-render` v0 (leg 4): RGBA8 straight-alpha framebuffer, source-over blending with truncating 8-bit division, integer pixel rects clipped to the canvas, ordered display list replayed via `Clear`/`FillRect` ops (`Color::blend_over`, `Framebuffer::fill_rect`). The future wgpu backend must match this pixel-for-pixel. | D4 requires a deterministic GPU-free path for headless/CI; the Phase 1 exit gate (screenshot vs. reference PNG) will compare against this model. Chosen as the simplest deterministic pixel model that supports alpha and clipping. |
