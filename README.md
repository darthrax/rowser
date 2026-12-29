# rowser

Working name for a fast, low-memory, Rust-based browser built around modern web standards.

> **Status: feasibility phase (December 2026).** There is no product code yet. This repository
> contains the feasibility study, feature plan, roadmap, and a reproducible benchmark harness used
> to ground the recommendation.

## TL;DR

- **Writing a new browser engine from scratch is not realistic** for a small team if the goal is
  "all modern web standards". The Web Platform Tests suite alone has ~1.17M subtests; Chrome
  passes 95.2%, Servo 76.7%, Blitz 11.1% (2026-12-29 snapshot).
- **Building a real browser is feasible now by embedding Servo** (a mostly-Rust engine with
  SpiderMonkey for JavaScript, Stylo for CSS, and WebRender for GPU rendering) and writing our own
  lean shell, features, media packaging, and performance work on top.
- **The 800 MB hello-world problem is real and fixable.** On the same machine and page:
  - Google Chrome 158: ~459 MiB PSS, ~1.7 GiB summed RSS, ~18 processes (headed, software GL)
  - Servo 0.9.0 nightly: 88 MiB PSS headless (1 process), 96 MiB with `--multiprocess`,
    ~181 MiB headed under software GL
  - Blitz browser (HTML/CSS only, no page JS): ~116 MiB PSS headed under software GL
- **Media:** progressive `<audio>`/`<video>` works in Servo via GStreamer (verified playing a VP8 +
  Opus WebM). Streaming sites that need **MSE**, **WebCodecs**, or **DRM/EME** (YouTube/Twitch
  streams, Netflix, Spotify, etc.) are **not supported by Servo today** and are the biggest
  product gaps to plan around.

## Read next

| Document | What it answers |
|---|---|
| [docs/feasibility.md](docs/feasibility.md) | Is it feasible? What are the options, recommendation, architecture, gaps, and risks? |
| [docs/features.md](docs/features.md) | Which features should the browser have, in what priority order, and what is out of scope? |
| [docs/roadmap.md](docs/roadmap.md) | What do we build first, with what exit criteria and a realistic timeline? |
| [docs/benchmarks.md](docs/benchmarks.md) | How the memory numbers were measured, raw results, screenshots, and how to reproduce them. |
| [bench/](bench/) | Benchmark pages, process-tree memory sampler, and media-test generator. |

## Recommendation in one paragraph

Adopt **Servo as the engine** (tracking its LTS channel for stability, contributing fixes
upstream) and build **our own browser shell and product features in Rust**: tabs, omnibox,
history/bookmarks/downloads, session restore, profiles, ad/tracker blocking, memory dashboard,
tab discarding, packaging/updates, and a lean UI. Target Linux (Wayland/X11) first, then macOS and
Windows. Treat full streaming/DRM media support as a separate phase gated on upstream engine work
and licensing decisions. See [docs/feasibility.md](docs/feasibility.md) for the full argument.
