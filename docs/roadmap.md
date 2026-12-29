# Roadmap

This plan assumes the recommended approach in [feasibility.md](feasibility.md): **embed Servo and
build our own lean browser shell in Rust**, Linux first. Feature IDs refer to
[features.md](features.md).

## Assumptions

- **Team:** 1–3 people working on it part-time to full-time. Timelines are range estimates; a
  solo part-time effort should expect the longer end or more.
- **Engine:** Servo via the `servo` crate, tracking the **LTS channel** (new LTS every 6 months,
  9 months of support) with selected upstream fixes; occasional nightly pin to pick up features.
- **Platform order:** Linux (Wayland/X11) → macOS → Windows. Android is post-1.0.
- **No engine fork:** we keep patches upstreamable and small; if we need deeper changes, we
  sponsor/contribute upstream instead of maintaining a divergent engine.
- **Performance budget is a feature:** every phase ends with measured PSS/RSS, startup, and
  binary size; regressions block release.

## Phase 0 — Proof of direction (1–2 weeks)

Goal: prove we can build, run, and measure our own shell on Servo, and lock the product decisions.

**Deliverables**

- [ ] Decision on the open questions in [feasibility.md §12](feasibility.md#12-open-decisions-for-the-user)
      (approach, DRM, platforms, resources, UI stack).
- [ ] `rowser` binary: fork/adapt `ports/servoshell` (or `winit_minimal` + egui) that opens a
      window, loads a URL from the command line, has back/forward/reload and an omnibox.
- [ ] Build scripts + CI (Linux): `cargo fmt --check`, `clippy -D warnings`, tests, release build.
- [ ] Benchmark harness in CI using `bench/measure_tree.py`:
  - hello-world headless and headed PSS/RSS, process count, startup time;
  - thresholds recorded (initial target: ≤ 150 MiB PSS headed hello-world, ≤ 100 MiB headless).
- [ ] Media smoke test: local VP8+Opus WebM plays in our binary (`bench/make_video.sh`).
- [ ] Top-20 site smoke list and initial pass/fail baseline; WPT focus-area numbers recorded.
- [ ] Upstream issue list: embedding API friction, top-site failures, MSE/WebCodecs status,
      sandbox/multiprocess validation.

**Exit criteria:** our branded window renders `hello.html` and a local video, CI is green, and
the memory numbers meet or beat the current Servo baseline (headless 88–96 MiB).

## Phase 1 — Alpha shell for Linux (2–4 months)

Goal: a usable technical-preview browser that a developer could try as a secondary browser.

**Deliverables (P0 unless noted)**

- **Tabs & windows:** C1, C2, C3, C12, C14; tab restore on startup (C9).
- **History, bookmarks, downloads:** C4, C5, C6, C13; SQLite via `rusqlite`; simple panel UI.
- **Profiles & privacy:** C10 (private window + profiles), N9, N3 (HTTPS-only), N4 cert viewer,
  N2 third-party cookie default; N8 permissions prompts for what the engine supports.
- **Page features:** C7 find-in-page, C8 zoom/fullscreen, D5 keyboard access, D7 experimental
  features toggle.
- **Memory:** N18 tab discarding (basic), N19 `about:memory`/task page, always-on PSS budget.
- **Media:** M1 progressive audio/video via GStreamer, M2 captions, M4 royalty-free codecs;
  package required GStreamer plugins (AppImage/deb).
- **Blocker (P1 stretch):** N6 ad/tracker blocking using `adblock-rust` + a default filter list.
- **Packaging:** PL1 Wayland/X11, PL2 AppImage + deb; PL11 startup budget.
- **Quality:** automated top-site smoke tests (D3 WebDriver/Playwright-style), crash on error
  pages, logs (D6); basic accessibility of UI (D4 partial).

**Explicitly not in Phase 1:** H.264/AAC (pending legal review), MSE/streaming sites, DRM,
macOS/Windows ports, extensions, sync, PDF viewer (use system viewer or mark unsupported).

**Exit criteria**

- Hello-world headed PSS ≤ 150 MiB on a real GPU desktop (or documented reason if not).
- 5 light tabs (e.g., Wikipedia/example pages) ≤ 400 MiB PSS.
- Top-20 smoke list: at least 60% render and are basically usable (link navigation, forms,
  scrolling, text input) documented per site.
- Local HTML5 video + captions play; media keys work.
- A new user can open, navigate, bookmark, download, restore session, use private window.

## Phase 2 — Public alpha, cross-platform (6–9 months)

Goal: a public alpha for Linux/macOS/Windows that can be a daily driver for some users, with
transparent compatibility and performance data.

**Deliverables**

- **Platforms:** PL4 macOS (Metal, notarization), PL5 Windows (D3D, code signing), PL6 system
  integration (file dialogs, notifications, clipboard, dark mode, media keys).
- **Updates & crash handling:** PL3 signed auto-update, PL8 opt-in crash reports, N15 tab crash
  recovery.
- **Media:** M3 media keys/MediaSession, M5 H.264/AAC after legal review (platform decoders or
  GStreamer libav), M6 hardware decode on Linux (VA-API) then macOS/Windows, M7 PiP, M8 WebAudio
  verification; document the codec matrix.
- **Web platform push:** enable and test Service Workers/IndexedDB/WebGL2/WebGPU behind the
  experimental toggle as upstream stabilizes; contribute fixes for the top-site failures from
  Phase 1; track WPT focus areas monthly.
- **Privacy/security:** N6 blocker default, N5 local blocklist, N1 HTTP cache, N13/CSP tests,
  N14 multiprocess (`-M`) + sandbox validation per platform, N17 optional.
- **Product:** C11 full settings, C15 vertical tabs/sidebar (P1), C18 save page (P1), C19 PiP,
  D1 devtools bridge (at minimum remote devtools + console/network), D3 WebDriver CI,
  D4 accessibility work, D6 diagnostics export, N10 password manager via OS keyring (P1).
- **Measurement & docs:** publish per-release memory/startup benchmarks; compatibility page;
  security notes; contribution guide; AGENTS.md architecture notes.

**Exit criteria**

- Top-100 site smoke list: ≥ 80% basically usable; every failure triaged with an upstream issue
  or documented limitation.
- Memory: 5 light tabs ≤ 400 MiB PSS; 20 mixed tabs ≤ 1.5 GiB PSS; heavy single SPA within 1.5×
  Chrome's PSS for the same page.
- Startup: ≤ 1 s warm to window and ≤ 2 s to paint local page on reference hardware.
- No P0 crash/regression in two consecutive weekly runs; sandbox enabled by default where tested.

## Phase 3 — Beta / 1.0 candidate (12–24 months, gated on upstream)

Goal: a stable, trustworthy daily browser for our target audience, with explicit scope.

**Could include**

- **Streaming:** MSE support for YouTube/Twitch/DASH/HLS-style sites (major upstream work;
  possible only with sponsored/upstream implementation). If not achieved, ship a clear
  "streaming not supported yet" state and keep progressive video excellent.
- **WebCodecs** for conferencing/recording sites; **WebRTC** maturity (permissions, indicators,
  echo cancellation via GStreamer).
- **Security hardening:** per-site content processes/isolation where feasible, sandbox audited,
  fuzzing targets for shell + parsers, external security review, bug bounty, fast update
  pipeline, reproducible builds.
- **Conformance:** WPT ≥ 85–90% overall or targeted ≥ 90% for HTML/CSS/DOM focus areas (depends
  on Servo pace; we contribute upstream); top-500 site smoke ≥ 95% usable.
- **Product polish:** C16 tab groups/search, C17 reader mode, C18 print-to-PDF evaluation,
  C20 userscripts, N7 DoH/proxy, N11 autofill (optional), N12 fingerprint presets, D1 richer
  devtools, settings sync (self-hosted, E2EE) as an opt-in lab feature.
- **Platforms:** maybe Android experimental (Servo has an embedder; UI is the work).

**Not promised at 1.0:** full Chrome parity, DRM/EME (unless licensed), WebExtensions ecosystem,
WebXR/BT/USB/Serial, mobile-first UI, all WPT subtests passing.

## Ongoing workstreams (every phase)

| Workstream | Cadence | Notes |
|---|---|---|
| Upstream Servo fixes | Weekly | CSS/layout/DOM/media/perf fixes; keep patches small; track issues |
| Top-site compatibility | Weekly | Automated smoke run; add sites from user reports; triage into engine vs shell |
| Memory/perf CI | Every PR + nightly | PSS/RSS headless + headed, startup, binary size, Speedometer 3.1 optional |
| Security | Every release | Dependency audit (`cargo audit`/`cargo deny`), fuzzing corpus, sandbox checks, licence review |
| WPT dashboard | Monthly | Track CSS/HTML/DOM/media/WebGL focus areas; pick 2–3 upstream wins per month |
| Release | Monthly-ish | Signed builds, changelog, known-issues list, rollback plan |
| Docs | Every architecture/feature change | README, AGENTS.md, decision records (`docs/decisions/`) |

## Upstream vs fork policy

- **Default:** fix in Servo upstream; pin our builds to an LTS or monthly release plus a small
  patch queue. If a fix is urgent for a top site, carry a temporary patch and open the upstream
  PR immediately.
- **Fork only if:** upstream cannot take a change in time and it blocks a release; then keep the
  fork minimal, documented, and merged back frequently.
- **Big bets (MSE, WebCodecs, site isolation):** do not silently fork; write a short decision
  record with cost/benefit and consider sponsoring upstream work.

## First two weeks, concretely

1. Confirm decisions: Servo-based; DRM out; Linux first; egui shell; time budget.
2. Set up repo: workspace crates (`rowser-app`, `rowser-core`, `rowser-ui`, `rowser-storage`),
   CI, `cargo deny`, licence headers (MPL-2.0 for repo, or dual where compatible).
3. Bring up `rowser-app`: copy the minimal embedding pattern from `components/servo` and the
   UI bits needed from `ports/servoshell`; get a window with omnibox loading URLs.
4. Wire `bench/measure_tree.py` into a `just bench`/`cargo xtask bench` command; record baseline
   in `docs/benchmarks.md`.
5. Run the local video page and verify playback; run 10–20 top sites; write the failure list.
6. Create the initial issues for Phase 1 features; estimate the first two sprints.
