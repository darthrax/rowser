# AGENTS.md — working agreement for AI agents

## What this project is

**rowser** (working name) is a **from-scratch, cross-platform browser engine and browser written in
Rust**. No Servo, no WebKit, no Chromium, no system WebView, no C++ engine. The engine core
(HTML/CSS/DOM/layout/style/events/script-glue/renderer/shell) is our code; only non-engine
infrastructure (windowing, GPU, TLS, storage, decode) may be crates. See
[docs/from-scratch-plan.md](docs/from-scratch-plan.md) and [docs/decisions.md](docs/decisions.md).

The finish line is **barebones Firefox/Chrome parity** as defined in
[docs/from-scratch-plan.md §1](docs/from-scratch-plan.md): the common web works on
Linux/macOS/Windows × x86_64/aarch64, gated by a pinned WPT subset (≥90%), a site-smoke suite
(≥80%), and `scripts/verify.sh`.

**Read first:** `README.md`, `docs/from-scratch-plan.md`, `docs/decisions.md`, and — when running as
a Relay leg — the packet's `charter.md` and `status.md`.

## Ground rules

- **From scratch:** do not add or reintroduce an existing browser engine (Servo/WebKit/Chromium/
  WebView) or vendor engine semantics. Follow the tier policy in [docs/decisions.md](docs/decisions.md).
- **JavaScript:** vendored Rust JS engine (Boa by default) behind the `rowser-script` seam only; we
  own all bindings/timers/bridging. Do not write a JIT engine in v1.
- **Scope:** work on the current task/Relay goal only. Do not change the agreed goal or scope; if
  something looks wrong, stop and record a blocker.
- **Linux first** for development and CI; macOS/Windows are tier-1 targets but developed after the
  Linux loop is green. No mobile, DRM, extensions, or WebXR unless explicitly scoped.
- **Small steps, always verified:** one concern per change, small commits. Never claim a check
  passed without running it; report failures and skips honestly.
- **No secrets, tokens, API keys, or PII** in code, logs, commits, or error messages.
- **Push every commit as it happens** (human instruction 2026-12-29, revises the former
  no-push default; docs/decisions.md D14). Never force-push or rewrite published history.
- **Ask before:** installing system packages, adding heavy/unusual dependencies, using `unsafe`,
  changing CI/verification gates, changing architecture, or destroying data (`target/`, profiles,
  git history).
- **Dependencies:** prefer crates already in the workspace; check licenses (MIT/Apache-2.0 preferred,
  no GPL); pin versions in `Cargo.lock`; avoid duplicate/unnecessary crates.
- **Workspace hygiene:** never delete `target/` (first builds are expensive); keep the repo clean;
  do not commit build artifacts, generated media (`bench/test.webm`), or Relay packets.
- **Docs follow code:** update `README.md`, `AGENTS.md`, and the relevant `docs/` file when commands,
  behavior, or architecture change. Remove stale instructions instead of piling on.

## Git workflow

Develop test-first with atomic commits on short-lived feature branches; land by fast-forward merge.
Full rules in [CONTRIBUTING.md](CONTRIBUTING.md). In short: TDD red→green→refactor; one concern per
commit (Conventional Commits); branch `feat/<slug>` or `leg/<n>-<slug>`; `./scripts/verify.sh` is the
single authoritative gate and must pass **locally** before every commit/merge — fix failures locally
first. CI is manual-only (`workflow_dispatch`) and never runs automatically. No force-push to `main`.

## Build, test, benchmark

- **Single gate:** `./scripts/verify.sh` must pass before every commit. Extend it as the workspace
  grows (fmt, clippy, tests, build, smoke); never weaken or bypass a gate to make a change pass
  without human approval.
- **TDD for logic:** write a failing test first, then the minimal implementation, then refactor.
  Name tests by behavior (`should_do_x_when_y`). No network/FS/IO in unit tests.
- **Rust quality:** `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`,
  strong types, explicit error handling with meaningful messages, no silent failures or bare
  catches, docstrings on public items. Avoid `unwrap()` in production paths.
- **Benchmarks:** `bench/measure_tree.py` samples peak PSS/RSS and process count. When changing
  shell/engine wiring, run the hello-world measurement and record command + numbers in the task notes
  or `docs/benchmarks.md`. Compare PSS primarily; note software-rendering caveats.
- **Media smoke:** `bench/make_video.sh` generates `bench/test.webm`; `bench/video.html` is the
  playback fixture. Use headless/Xvfb when a visible window is not available.

## Working on the engine

- Read the **pinned dependency sources locally** (via `cargo doc`/`~/.cargo/registry`) instead of
  guessing APIs. Keep a short list of allowed Tier-A crates in `docs/decisions.md`.
- Prefer `cargo check -p <crate>` / focused builds while iterating; only build the full workspace
  when needed. Keep the shared `target/` directory and use `ccache`.
- Where possible, follow known-good patterns from the crate docs rather than inventing call patterns.
  If an API seems missing, check the local source and docs before assuming; if still missing, record a
  blocker with the exact error.
- Do not vendor or patch third-party crates unless the human approves; pin the dependency and write
  down the revision in `docs/decisions.md`.

## When stuck

- Investigate first; don't shotgun. If two consecutive attempts fail on the same error, or a
  decision/permission/licensing/environment question comes up, **stop and record a blocker** with:
  what you tried, exact errors, and the smallest help needed.
- Escalate for: missing product decisions, system package installs, network/download permissions,
  security-sensitive code/sandboxing, cross-platform specifics, engine/API internals, upstream
  contributions, or anything outside the active scope.
- In a Relay: follow the relay-runner skill. Refresh the baton (`status.md`) and append to `log.md`
  before handoff; handoff is the final action; dispatch at most one successor; stop visibly when done
  or when help is needed. Do not hide blockers by trying endlessly.

## Continuity

- Relay packets live under `.pi-web/relays/<name>/` in this checkout and are never committed.
- The packet's `charter.md` is the agreed goal, `status.md` is the compact baton, `log.md` is the
  history. Keep them current and compact; point to repo docs instead of copying them.
- Each fresh leg/context should inspect the actual repo state (`git status`, `git log`, files) rather
  than trusting memory. Leave the working tree clean with committed, verified changes.
