# From-scratch Rust browser — master plan

**Status:** Active. Human approved dispatch on 2026-12-29; the Relay chain runs unattended
(packet: `.pi-web/relays/rowser-from-scratch/`, never committed).
**Direction (locked):** a browser engine and browser written **from the ground up in Rust**. No
Servo, no WebKit, no Chromium, no system WebView, no C++ engine. This supersedes the earlier
Servo-embedding recommendation in [feasibility.md](feasibility.md); that document is retained as
the *why-not* record and as a source of measurements, not as the chosen path.

Related: [decisions.md](decisions.md) (locked choices) · [features.md](features.md) (tier list) ·
[roadmap.md](roadmap.md) (phasing) · [benchmarks.md](benchmarks.md) (baselines) · `AGENTS.md`
(working agreement for the automated legs).

---

## 1. What "barebones Firefox/Chrome parity" actually means

"Parity" is not a slogan; it is a testable floor. For this project **barebones parity** means a
from-scratch Rust browser that, on a fresh install, lets an ordinary person do ordinary web
browsing on the *common* web, on every mainstream OS and CPU, without extensions or DRM. Concretely
it is the union of the following, each with a machine-checkable acceptance test:

**Web platform floor (must work):**

- HTML5 parsing + DOM + events (click, input, key, scroll, focus).
- CSS: box model, flex, grid, position, typography, media queries, custom properties, basic
  transitions/animations.
- Fonts: system + `@font-face`, fallback chains, basic bidi/RTL.
- Images: PNG, JPEG, GIF, WebP, inline SVG (basic shapes/text).
- Forms: text/checkbox/radio/select/textarea/button, validation, submission.
- Text selection + copy/paste; find-in-page; zoom; scroll (wheel/keys/touch).
- Networking: HTTP/1.1 + HTTP/2, TLS, redirects, compression, caching, cookies.
- Storage: cookies, localStorage, sessionStorage.
- JS APIs: `fetch`/XHR, WebSocket, `URL`/history, timers, promises, basic DOM APIs.
- Security basics: CORS, CSP enforcement, mixed-content blocking, HTTPS.

**JavaScript expectation (honest):** v1 runs site JS at **interpreter grade**. That is enough for
the common web (search, wiki, news, docs, e-commerce, light dashboards). Heavy single-page apps
(Gmail, X, YouTube, Maps) are **best-effort, not parity**. A production JIT is a later workstream,
not part of the barebones floor.

**Media floor:** `<audio>`/`<video>` for WebM (VP8/VP9) + Opus/Vorbis and MP3; captions; basic
controls. MP4/H.264/AAC and hardware decode are **deferred** (patent/licensing), not in the floor.

**Browser floor:** tabs, omnibox, history, bookmarks, downloads, session restore, error pages,
settings, dark mode, HiDPI, keyboard nav, context menus, per-tab crash isolation, safe defaults.

**Platform floor:** Linux, macOS, Windows × x86_64, aarch64. (riscv64-linux and wasm32 are
*tier-2 experimental*, not parity. Mobile is out.)

**Parity gates (must pass):**

- A pinned **WPT subset** (html/css/dom focus areas) at **≥90%**.
- A curated **site-smoke suite** of ~100 common sites at **≥80% "basically usable"** (renders,
  links navigate, text inputs work, scroll, basic video plays).
- `scripts/verify.sh` green on every leg.

**Explicitly NOT parity:** browser extensions, DRM/Widevine, 100% WPT, heavy-SPA performance,
mobile, WebXR, WebRTC parity, print-to-PDF, account sync, perfect i18n shaping.

This definition is the finish line. Anything outside it is out of scope unless the human adds it.

---

## 2. Architecture (from scratch, Rust, cross-platform)

Principle: **the browser engine is ours; only non-engine infrastructure may be crates.** The
dependency policy in [decisions.md](decisions.md) defines three tiers:

- **Tier A — OS/infra crates (allowed):** windowing, GPU, TLS, async, fonts, image/audio decode,
  SQLite. These are not browser-engine semantics.
- **Tier B — format/parsing helpers (allowed only if they carry no browser semantics):** e.g. a
  pure-Rust UTF-8/Unicode helper. (HTML/CSS parsers are Tier C — ours.)
- **Tier C — browser-engine semantics (must be our code):** HTML parser, DOM, CSS parser + style
  + layout, event model, script bindings, media elements, renderer, browser shell.

### Crate/workspace shape

| Crate | Responsibility | Tier |
|---|---|---|
| `rowser-app` | binary entry, winit event loop, OS lifecycle, window | A (winit) + shell |
| `rowser-render` | wgpu renderer, paint/display-list, CPU rasterizer fallback, HiDPI | A (wgpu) + our paint |
| `rowser-text` | shaping, font matching, bidi, line breaking | A (fontdb/shaper) + our layout |
| `rowser-image` | decode + resize + cache | A (image crates) + our cache |
| `rowser-dom` | HTML parser, DOM tree, mutations, observers | **C (ours)** |
| `rowser-css` | CSS parser, selector matching, cascade, style | **C (ours)** |
| `rowser-layout` | box/inline/flex/grid/table layout, fragmentation | **C (ours)** |
| `rowser-script` | JS glue over the vendored engine, Web IDL bindings, timers | **C (ours)** + vendor JS |
| `rowser-net` | HTTP/2, TLS, cache, cookies, redirects, compression | A (hyper/rustls) + our policy |
| `rowser-storage` | SQLite history/bookmarks/settings; prefs | A (rusqlite) |
| `rowser-media` | audio/video elements, decoders, captions | A (cpal/symphonia/decoders) + our elements |
| `rowser-ui` | tabs, omnibox, panels, context menus, settings | ours (egui or winit-drawn) |
| `rowser-shell` | browser behavior: navigation, history, downloads, sessions, permissions | ours |
| `rowser-smoke` | site-smoke harness: fixture suite, runner, reporting (test infrastructure) | ours (Tier C tooling) |

### Cross-platform / cross-arch strategy

- **winit** for windowing/input on Linux (X11/Wayland), macOS, Windows.
- **wgpu** for rendering: Vulkan (Linux/Windows), Metal (macOS), GL fallback; CPU rasterizer for
  headless CI and software-only machines.
- **Tier 1 supported:** Linux/macOS/Windows × x86_64/aarch64.
- **Tier 2 experimental:** riscv64gc-linux, wasm32 (run-in-browser). Not parity; best-effort.
- CI matrix builds + smoke-tests each tier-1 target; tier-2 is build-only until stable.

### JavaScript (the honest decision)

Writing a production JIT JS engine from scratch is a multi-year, multi-team effort and is **not**
compatible with "done without me" on a 3B-active local model. Default (locked in
[decisions.md](decisions.md)): **vendor a Rust JS engine crate (Boa)** as a dependency with a clean
`rowser-script` seam so it can be swapped or replaced later. `rowser-script` owns all Web IDL
bindings, timers, and DOM↔JS bridging; the vendored engine owns only ECMAScript. If the human later
demands a truly from-scratch JS engine, that is a separate multi-year track and changes the
timeline materially.

---

## 3. Fully-automated Relay operation (no human in the loop)

Mechanics follow the **relay** and **relay-runner** skills. Packet:
`.pi-web/relays/rowser-from-scratch/` (`charter.md`, `status.md`, `log.md`; `decisions.md` lives in
the repo and is referenced, not copied). Packet files are never committed.

**How "leg after leg until done" works:** each leg reads `charter.md` + `status.md`, inspects the
real repo, does **one gate-visible slice** (a module + its tests), runs `scripts/verify.sh`,
commits, refreshes the baton, appends the log, then calls `dispatch_relay` once for the next leg.
The chain runs unattended. The final leg performs the bounded fresh-context **final review**
(≤3 review attempts). The chain stops visibly when the parity gates pass (final review approves)
or when a hard blocker trips the stall policy.

**Zero-human design (why the human isn't needed):**

- Every ambiguous choice is pre-decided in [decisions.md](decisions.md) with a default; legs consult
  it instead of asking.
- **Default rule:** if a genuinely new ambiguity appears, pick the *simplest approach that passes
  the gate*, record it in `decisions.md`, and continue. Do not ask.
- **Stall policy:** two consecutive failed attempts on the same gate, or an unresolved
  decision/permission/licensing/environment blocker, => mark `Needs help`, record evidence, and
  **stop visibly**. This is the only human-escalation valve; the human may ignore it and let the
  chain stop, or resume later. It is not a request for input mid-leg.
- **No push by default.** Legs commit locally; remote/push only on explicit human instruction.

**Model / budget:** run on `5060TI/Qwen4-35B-A3B` (35B MoE, ~3B active, 262k ctx), thinking level
inherited (xhigh/max). Tokens are free, but the model is the bottleneck, so **granularity beats
length**: keep legs to one module + tests, TDD red→green, no long refactors, small context.

**Realistic leg count (correcting the 100k estimate):** legs are feature-slices, not micro-edits.
Expect roughly: bootstrap ~10–20 legs; tier-0 render/HTML/CSS ~80–150; JS/net/storage ~60–120;
browser UX ~80–150; media ~30–60; cross-platform + parity + polish ~80–200. **Total ~300–1,000
legs**, not 100,000. With a small model add headroom; a budget cap (e.g. 1,500 legs) plus the stall
policy prevents runaway chaining. "100k legs" is the wrong granularity; the right unit is a
verified slice.

---

## 4. Build phases and exit gates

Each phase ends only when `scripts/verify.sh` is green **and** the phase's acceptance tests pass.

- **Phase 0 — bootstrap:** workspace, crate skeletons, `scripts/verify.sh` (fmt/clippy/test/build +
  smoke), site-smoke + WPT-subset harness, CI matrix stub, docs. *Exit:* gate runs and passes on an
  empty window.
- **Phase 1 — render core:** winit window, wgpu surface, CPU rasterizer fallback, paint
  display-list, text shaping + fonts, image decode. *Exit:* headless screenshot of a styled page
  matches a reference PNG.
- **Phase 2 — HTML/CSS/DOM:** HTML parser, DOM, style, layout (block/inline/flex/grid/position),
  events, scroll. *Exit:* static styled pages + simple interaction pass site-smoke subset.
- **Phase 3 — JS + net + storage:** vendored JS glue, `fetch`/XHR, WebSocket, cookies, cache,
  storage, CORS/CSP. *Exit:* JS-driven common sites pass subset; network/storage tests pass.
- **Phase 4 — browser UX:** tabs, omnibox, history, bookmarks, downloads, session restore,
  settings, context menus, error pages, crash isolation. *Exit:* UX acceptance tests pass.
- **Phase 5 — media:** audio (WebM/Opus/Vorbis/MP3), captions, controls; video (VP8/VP9) best-effort.
  *Exit:* media smoke page plays and seeks.
- **Phase 6 — cross-platform:** tier-1 matrix green (Linux/macOS/Windows × x86_64/aarch64); tier-2
  build-only. *Exit:* matrix smoke passes.
- **Phase 7 — parity + final:** WPT subset ≥90%, site-smoke ≥80%, perf/memory budgets, fresh-context
  final review (≤3 attempts). *Exit:* final review approves.

---

## 5. Pre-dispatch checklist (readiness)

- [x] Human replies **"Approve and dispatch"** to the drafted packet (this plan + decisions) — done 2026-12-29.
- [x] [decisions.md](decisions.md) locked (defaults for every ambiguity).
- [x] `scripts/verify.sh` exists and is the arbiter (fmt, clippy `-D warnings`, tests, build, smoke) — Rust steps wired in leg 1.
- [x] Site-smoke harness + pinned WPT-subset harness exist with local fixtures — site-smoke harness landed in leg 3 (lifecycle semantics, D21/D22); **content checks landed in leg 19 (D38: per-fixture pixel expectations over the headless render — the ≥80% gate is no longer vacuous)**; WPT subset deferred until the engine exists (D22).
- [x] Headless screenshot diffing works (v0): `rowser-app --screenshot` + byte-compare against `fixtures/screenshots/sample-page.png` in `verify.sh` (leg 5, D24). The tier-1 CI matrix stub remains deferred to Phase 6 (D21), where tier-1 builds become meaningful (CI is manual-only and cannot be verified locally).
- [x] Git repo initialized; `.gitignore` excludes `.pi-web/relays/`, `target/`, generated media.
- [x] Relay packet drafted (done) with status `Draft — awaiting approval; not dispatched` — since dispatched and `Active`.
- [x] Stall/review/budget policy recorded in the packet.
- [x] Model override configured: `5060TI/Qwen4-35B-A3B`.

## 6. What "done" looks like

The relay reports **Complete** only when the §1 parity gates pass and the final review approves,
with evidence (gate logs, WPT/site-smoke numbers, screenshots, memory numbers). Otherwise it stops
visibly as `Needs help` with a recorded blocker. There is no silent "almost done."
