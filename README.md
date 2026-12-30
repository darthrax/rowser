# rowser

Working name for a **from-scratch, cross-platform browser written in Rust** — no Servo, no WebKit,
no Chromium, no system WebView. The engine core (HTML/CSS/DOM/layout/style/events/script-glue/
renderer/shell) is our code; only non-engine infrastructure may be crates.

> **Status: development in progress.** The Relay chain is dispatched and active (approved
> 2026-12-29); the Cargo workspace is bootstrapped, `rowser-app` presents the embedded default
> start page (leg 42, D50 — the D36-recorded default-render switch) in a winit window through the
> wgpu backend — falling back to an empty window when no usable GPU
> exists (headless-safe), the Phase 1 render core is landing (paint display list + CPU rasterizer,
> headless screenshot pipeline, image decode/resize/cache in `rowser-image`, wgpu windowed
> presentation, font discovery + CSS-like matching, text shaping, glyph rasterization, font
> metrics, bidi run segmentation, and greedy line breaking in `rowser-text`; the screenshot reference
> now renders a wrapped real fixture-font paragraph through the
> bidi → shaping → metrics → line breaking → rasterization → blit pipeline),
> Phase 2 content work has started — `rowser-dom` parses HTML into a DOM tree
> (tokenizer + tree builder v0, pinned by system tests over the site-smoke
> fixtures), `rowser-css` parses stylesheets, matches selectors against the
> DOM, and resolves the cascade (v0, pinned over the fixture stylesheets),
> `rowser-layout` builds the box tree from DOM + cascade and lays out the
> CSS box model with block/inline flow (v0, pinned over the fixture pages;
> tables lay out since leg 43 — D51; flex rows since leg 44 — D52;
> grid rows since leg 45 — D53; positioning since leg 46 — D54), and
> `rowser-app` renders real HTML files
> headlessly through the full pipeline (`--render <html> <png>`: parse →
> style → layout → display-list glue → rasterize, leg 16 D35), gated by a
> second byte-compared reference over the box-model fixture; `rowser-app`
> also presents real HTML files in the winit window (positional `<html>`
> argument, leg 17 D36), or the document fetched from `--url` (leg 61 D69
> — the production navigation entry over the D67 socket connector with
> bundled Mozilla roots; content resolved fail-fast before the event loop,
> D26 stretch semantics unchanged), and the windowed page scrolls with
> keyboard and wheel input (leg 18 D37 — pure scroll state + scroll-offset
> seam: translate-and-re-rasterize, no relayout), while the `rowser-smoke`
> site-smoke harness passes every fixture through that windowed path under
> Xvfb **and checks its rendered content** (leg 19 D38 — headless render
> per fixture, decoded and evaluated against committed pixel expectations:
> exact pixels, uniform regions, ink presence, plus the canvas-size
> baseline), so the suite's ≥80% parity metric measures content, not just
> lifecycle; `rowser-layout` carries inline content as styled runs with
> interaction identity and per-run hit geometry (leg 20 D39 — the recorded
> prerequisite for link hit-testing, pixels unchanged), and
> `rowser-app` turns windowed clicks into interaction over that geometry
> (leg 21 D40 — pure hit-testing + focus state, a painted focus ring on
> the focused link, default pixels unchanged), and form controls become
> focusable single runs over their value (leg 23 D41 — a windowed click
> focuses `input`/`select`/`textarea`/`button`), and focused text controls
> become editable (leg 24 D42 — typing, Backspace/Delete, and caret moves
> into a focused text `input`/`textarea` re-layout the page over the edited
> value), and checkbox/radio controls become toggleable with a painted
> control box (leg 25 D43 — a click or Space toggles; a radio checks
> itself and unchecks its same-name siblings; the box's border and checked
> mark stand in for the control's placeholder value text), and empty-valued
> form controls gain intrinsic-box geometry (leg 30 D45 — an empty
> `input`/`textarea`/`select`/`button` paints a click/focus-able control
> box at its pen instead of leaving no run at all), and a focused
> text-editable control paints a caret glyph at its caret offset (leg 33
> D46 — a 1 px bar over the caret's line content area; caret-only moves
> re-present without re-layout), and a focused `<select>` steps its
> selection with the arrow keys (leg 34 D47 — clamped at the ends, no
> wrap; the selection survives edit re-layouts), and a window resize
> re-lays a real content page out at the new surface width and
> re-rasterizes at the new canvas (leg 40 D48 — viewport-width-dependent
> geometry follows the window; the scroll offset re-clamps to the
> re-laid-out content; the placeholder keeps its fixed sample raster),
> and the
> `rowser-smoke` fixture suite grows toward the ~100-site parity target
> (legs 26–29 D44 — batches 1–4 add thirty-two common-web-shape
> fixtures, each pinned by measured content checks; leg 30 adds the
> `empty-controls` box pin; leg 31 adds batch 5 — eight form-surface
> shapes the D45 intrinsic boxes unblocked; leg 32 adds batch 6 — eight
> semantic-tag shapes: figure/figcaption, details/summary, fieldset,
> dialog, hgroup, ordered steps, chat thread, address; leg 35 adds
> batch 7 — eight commerce shapes: product card, product rows, cart
> lines, cart summary, order confirmation, shipping radios, promo
> strip, review card; leg 36 adds batch 8 — eight media and utility
> shapes: video player, image gallery, avatar list, keyboard
> shortcuts, badge row, loading skeleton, code diff, notification
> stack; leg 37 adds batch 9 — eight data and productivity shapes:
> calendar week, chart bars, file list, kanban column, release notes,
> sitemap, table of contents, toolbar; leg 38 adds batch 10 — eight
> interaction and state shapes: author bio, media object, CTA panel,
> load-more list, glossary, empty state, checklist, zebra rows; leg 39
> adds batch 11 — nine structural and adjacency shapes: nested panel,
> empty panel, padded percent, button pair, password input, footer
> dark ink, text wrap ink, span highlight, heading scale — the suite
> reaches the ~100-site target at one hundred fixtures; leg 43 adds the
> table layout algorithm (D51) and its first painted fixture,
> data-table — 101 fixtures; leg 44 adds flex layout v0 (D52) and
> repins `layout-flex` as a real grown row; leg 45 adds grid layout v0
> (D53) — row-major auto-flow over explicit `grid-template-columns`
> tracks), while the
> `scripts/verify.sh`
> Rust gate is green. The agent control surface is recorded as
> decision D49 (leg 41) — an MCP server plus a WebDriver-compatible
> automation endpoint as a thin control plane over the shell/devtools
> APIs (human-approved P1 scope); implementation lands after the
> browser shell exists. The windowed entry presents the embedded start
> page by default since leg 42 (D50 — the D36-recorded
> default-render switch; the D24 placeholder remains the `--screenshot`
> reference). **Phase 3 opens at leg 47 (D55):** `rowser-script` carries the
> first JS seam — the vendored engine (Boa 0.22, D3/D13) behind a typed,
> fail-closed boundary: `JsEngine` evaluates ECMAScript in a persistent
> page-script realm and returns `ScriptValue`/`ScriptError`; the engine's
> types never cross the crate API. **Event-loop v0 landed at leg 48
> (D56):** `JsEngine` flushes promise jobs (`run_jobs`) and fires
> `setTimeout`/`clearTimeout` timers over a host-driven virtual clock
> (`set_clock`/`run_due_timers`). **Event model v0 landed at leg 49
> (D57):** `Event`/`CustomEvent` + `addEventListener`/
> `removeEventListener`/`dispatchEvent` over per-target listener stores —
> registration-order dispatch with a microtask checkpoint. **DOM bridge v0
> landed at leg 50 (D58):** `document`/`window` + element/text nodes as
> per-element event targets — `createElement`/`appendChild`/`textContent`/
> `getElementById`/`click()` over hidden per-node state. **Hydration v0
> landed at leg 51 (D59):** `JsEngine::hydrate` mirrors a parsed
> `rowser-dom` document into the realm body — the layout's content
> convention (the first `<body>` element, else the top-level nodes), so
> `getElementById`/`textContent`/events see the parsed page. **Windowed
> click→dispatch wiring landed at leg 52 (D60):** the parser assigns stable
> document-order element ids, the run identity carries them, hydration
> records a source-id → realm-element map, and a window click on an
> identified run dispatches `click` onto the hydrated element (button
> activation, D43). **Event propagation v0 landed at leg 53 (D61):**
> dispatch walks the realm tree — a capture phase (outermost inward),
> at-target (registration order), and a bubble phase (innermost outward,
> gated on `bubbles`) — with the window joining the path via the document
> root, so window/body delegation listeners fire for bubbled events and
> windowed clicks. **Selector queries v0 landed at leg 54 (D62):**
> `querySelector`/`querySelectorAll` walk the realm tree over the
> `rowser-css` selector subset (type/class/id/universal, descendant/child
> combinators, comma lists) — the first match or `null`, the document-order
> match array, the root itself never matching. **Document event trio landed at
> leg 55 (D63):** `document` carries the same `addEventListener`/
> `removeEventListener`/`dispatchEvent` trio as every element, so document
> delegation listeners fire over the D61 propagation path (capture before the
> target, bubble after it) and `document` works as a direct event target.
> **Keyboard button activation landed at leg 56 (D64):** Enter/Space on a
> focused `<button>` dispatch its `click` through the same D60 identity path
> — the keyboard shape of the windowed click dispatch;
> fetch rides a later Phase 3 slice. **Net policy core landed at leg 57
> (D65):** `rowser-net` opens with its policy core — the URL model
> (parse/resolve/serialize, WHATWG-inspired subset) and the cookie jar
> (`Set-Cookie` parsing + domain/path matching + expiry + the secure policy,
> RFC 6265-inspired subset) — the hermetic ground the HTTP transport
> (hyper/rustls, D11) and fetch/XHR ride on. **Net transport v0 landed at
> leg 58 (D66):** `rowser-net` adds the HTTP/1.1 wire codec (request
> serialization, fail-closed head parsing, Content-Length/chunked/
> read-until-close framing), the synchronous `Send + Sync` `Connector` seam
> (the hyper/rustls connector rides it per D11), the redirect policy
> (301/302/303/307/308 with the POST→GET shape and the 20-hop cap), and
> the cookie-jar integration (attach/store per hop) — the
> offline-deterministic transport core that fetch/XHR and link navigation
> ride on. **Socket connector v0 landed at leg 59 (D67):** `rowser-net`'s
> `SocketConnector` rides the D66 seam with real sockets — `http:` over
> `std::net` TCP (connect + I/O deadlines, multi-address fallback), `https:`
> over rustls TLS (ring provider; caller-injected trust anchors, fail-closed
> verification) — the D66 codec stays the single wire-format source, so
> `Client::fetch` now exchanges over the wire (offline-verified against
> localhost mock servers); link navigation and the fetch/XHR glue ride next.
> **Link navigation v0 landed at leg 60 (D68):** `rowser-shell` opens with its
> navigation surface — `Navigation` owns the cookie jar's lifetime and the
> wall clock (the D56 posture) over the injected connector seam, and the
> windowed `apply_click` navigates a clicked link (href resolved against the
> document's base URL; page + script surface rebuild; failures keep the
> presented page) — the v0 file/default-page entries have no URL yet, so the
> production entry rides the URL-entry leg together with the trust-anchors
> decision; fetch/XHR glue, storage, and the hyper/HTTP2 leg ride next.
> This repository holds
> the plan, the locked decisions, the
> feature tiers, the roadmap, a benchmark harness, and the Relay packet at
> `.pi-web/relays/rowser-from-scratch/` (working state, never committed).

**Repository:** <https://github.com/darthrax/rowser> (public). Developed test-first with atomic
commits on feature branches; `./scripts/verify.sh` is the single authoritative gate and must pass
**locally** before every commit/merge. CI is manual-only (`workflow_dispatch`) and never runs
automatically ([.github/workflows/ci.yml](.github/workflows/ci.yml)). Workflow rules:
[CONTRIBUTING.md](CONTRIBUTING.md).

## TL;DR

- **Direction (locked):** build a modern browser engine + browser from the ground up in Rust, running
  on Linux/macOS/Windows × x86_64/aarch64. See [docs/from-scratch-plan.md](docs/from-scratch-plan.md).
- **"Barebones Firefox/Chrome parity" is a testable floor**, not a slogan: the common web (search,
  wiki, news, docs, e-commerce, light apps) renders and interacts correctly; HTML/CSS/DOM/events,
  flex/grid/position, fonts, images, forms, selection, history/bookmarks/tabs/downloads/sessions,
  cookies/storage, fetch/WebSocket, CORS/CSP, HTTP/2/TLS, basic WebM/MP3 media; gated by a pinned
  **WPT subset ≥90%** and a **site-smoke suite ≥80%** plus `scripts/verify.sh`. Heavy SPAs, DRM,
  extensions, mobile, and WebXR are explicitly out. See
  [docs/from-scratch-plan.md §1](docs/from-scratch-plan.md).
- **JavaScript:** vendored Rust JS engine (Boa by default) behind a `rowser-script` seam; we own all
  bindings. A from-scratch JIT engine is a separate multi-year track. See
  [docs/decisions.md](docs/decisions.md).
- **Fully automated:** a Relay chain of small, gate-verified legs runs unattended on the local model;
  the human is not in the loop except to approve the initial dispatch and to see any visible stop.
  Expect ~300–1,000 legs, not 100,000. See [docs/from-scratch-plan.md §3](docs/from-scratch-plan.md).
- **The 800 MB problem is the design goal:** lean by default, one renderer, tab discarding, and a
  measured memory budget from day one. Baselines and harness live in [docs/benchmarks.md](docs/benchmarks.md)
  and [bench/](bench/).

## Try it

```sh
cargo run -p rowser-app             # default start-page window (needs a display; Xvfb is fine)
cargo run -p rowser-app -- --smoke  # headless smoke check
cargo run -p rowser-app -- --exit-after 1000  # bounded window run (CI/headless)
cargo run -p rowser-app -- fixtures/site-smoke/styles.html  # window showing a real page (leg 17, D36)
cargo run -p rowser-app -- fixtures/site-smoke/styles.html --scroll 200  # window with an initial scroll offset, clamped to the page (leg 18, D37)
cargo run -p rowser-app -- --url https://example.com/  # window showing a fetched HTTPS page through the bundled roots (leg 61, D69; needs network + a display)
cargo run -p rowser-app -- --screenshot /tmp/shot.png  # headless PNG of the placeholder page (D24)
cargo run -p rowser-app -- --render fixtures/site-smoke/styles.html /tmp/styles.png  # headless PNG of real content (D35)
cargo run -p rowser-smoke -- --list # list the site-smoke fixture suite
cargo run -p rowser-smoke -- --exit-after 300 # run the site-smoke suite (needs a display)
```

Web storage (D79): pages loaded through `--url` expose `localStorage`/`sessionStorage`.
`localStorage` entries persist in the profile store — `$ROUSER_PROFILE_DIR/storage.sqlite3`,
or `$HOME/.local/share/rowser/storage.sqlite3` by default (the directory is created on
first use; a run without a resolvable profile dir proceeds without storage). `sessionStorage`
is per-run: same-tab navigations keep the entries, and they never ride the disk. File and
default pages carry no storage globals (`typeof localStorage === 'undefined'`).

Cookie persistence (D80): pages loaded through `--url` keep persistent cookies (those
carrying an expiry) across restarts — `$ROUSER_PROFILE_DIR/cookies.txt`, or
`$HOME/.local/share/rowser/cookies.txt` by default (saved at navigation, form submission,
and fetch time, and flushed at exit; a run without a resolvable profile dir proceeds
without persistence). Session cookies (no expiry) are memory-only — the browser shape.

## Read next

| Document | What it answers |
|---|---|
| [docs/from-scratch-plan.md](docs/from-scratch-plan.md) | The master plan: parity definition, architecture, phases, checklist, Relay ops. |
| [docs/decisions.md](docs/decisions.md) | Locked choices (defaults) so the automated legs never ask a human. |
| [docs/features.md](docs/features.md) | Feature tiers (P0/P1/P2/out-of-scope). |
| [docs/roadmap.md](docs/roadmap.md) | Phased build order with exit gates. |
| [docs/benchmarks.md](docs/benchmarks.md) | Measured baselines + how to reproduce. |
| [docs/feasibility.md](docs/feasibility.md) | The earlier Servo-embedding study, kept as the why-not record. |
| [bench/](bench/) | Benchmark pages, process-tree memory sampler, media-test generator. |

## Next step

The Relay chain is **Active** at `.pi-web/relays/rowser-from-scratch/` (human approval recorded
2026-12-29). Legs run unattended on the local model; the packet's `status.md` is the baton and
records the current position and remaining gaps.
