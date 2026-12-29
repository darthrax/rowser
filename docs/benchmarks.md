# Benchmark notes: hello-world memory and media playback

**Date:** 2026-12-29 · **Harness:** [`bench/measure_tree.py`](../bench/measure_tree.py) ·
**Reproduce:** [`bench/README.md`](../bench/README.md)

## Question

The project exists because rendering a hello-world page in a mainstream browser can cost hundreds
of megabytes. How heavy is a Servo-based browser on the same page, and how does Blitz compare?
Does audio/video playback work out of the box?

## Setup

- **Machine:** Linux 7.0.0-48-generic, x86_64, 12 logical CPUs, AMD Renoir integrated GPU
  (unused under Xvfb), 30 GiB RAM, Wayland session.
- **Page:** `bench/hello.html` — **121 bytes**, local `file://` URL, title "Hello".
- **Method:** Launch a fresh browser profile, sample the whole process tree every 250 ms for
  12–15 s, record peak PSS and peak summed RSS, verified by screenshot that the page rendered.
  All GUI runs used **Xvfb 1280×900×24 with software rendering** (Mesa llvmpipe / lavapipe /
  SwiftShader) and forced X11 (`WAYLAND_DISPLAY` unset). Headed runs include the browser UI;
  headless runs do not.
- **Versions:**
  - Google Chrome 158.0.8127.107 (system install)
  - Servo 0.9.0 nightly, 2026-12-28 build (`servo-x86_64-linux-gnu.tar.gz`, 51,185,097 bytes;
    extracted `servoshell` 139,552,112 bytes), `--headless` / headed under Xvfb, default prefs.
  - Blitz browser build `0e70ecc` (2026-12-22), Linux x86_64 AppImage (17,421,504 bytes),
    extracted and run via `AppRun`; no page JavaScript; software Vulkan under Xvfb.
  - Firefox not measured (system Firefox snap was already running in the user session).

## Results

MiB, peak over the sampling window. **PSS** divides shared pages between sharers — the best single
number for memory impact. **Summed RSS** adds each process's RSS, counting shared libraries/pages
multiple times; it is closer to what people see in `top`/`ps` and to the "800 MB" complaint.

| Browser / mode | App PSS | App summed RSS | App processes | Notes |
|---|---:|---:|---:|---|
| Chrome 158, headed (Xvfb) | ~459 MiB | ~1,680 MiB | ~18 | Raw tree totals incl. Xvfb: 476 / 1,746 MiB, 19 pids |
| Chrome 158, `--headless=new` | 391 MiB | 1,462 MiB | 17 | Fresh profile, software GL |
| **Servo 0.9.0, `--headless`** | **88 MiB** | **156 MiB** | **1** | Repeat run: 88.5 MiB PSS; screenshot verified |
| **Servo 0.9.0, `--headless -M`** | **96 MiB** | **193 MiB** | **2** | Multiprocess (embedder + content); screenshot verified |
| **Servo 0.9.0, headed (Xvfb)** | **~181 MiB** | **~248 MiB** | **1** | Raw tree total 199 / 317 MiB incl. Xvfb 17.5; software GL inflates |
| Blitz `0e70ecc`, headed (Xvfb) | ~116 MiB | ~182 MiB | 1 | Raw tree total 135 / 251 MiB incl. Xvfb 17.5; browser UI, no page JS |

**Takeaways**

- Chrome's hello world costs **~4–5× Servo in PSS** (~18 processes vs 1–2) and **~7–9× in summed
  RSS** in this test. The "800 MB–2 GB for hello world" experience is confirmed on this machine.
- Servo's **lowest-footprint mode is ~88 MiB PSS with a single process** — an order of magnitude
  below what the user is trying to escape. The headed number under software GL (~181 MiB) is
  higher than we expect on a real GPU; it needs re-measuring on the real Wayland session.
- Blitz's browser is also small (~116 MiB PSS with software Vulkan), showing that a lean
  HTML/CSS renderer is feasible; but it does not run page JavaScript, so it is not an
  apples-to-apples "modern web" browser.

### Screenshots (proof of rendering)

Servo 0.9.0 nightly, headed under Xvfb, `bench/hello.html`:

![Servo 0.9.0 servoshell showing Hello, world! and its basic tab/URL bar UI](images/servo-hello-gui.png)

Blitz browser `0e70ecc`, X11/Xvfb, same page:

![Blitz browser showing Hello, world! with tab bar and address bar](images/blitz-hello-gui.png)

Servo 0.9.0 nightly playing `bench/test.webm` (VP8 + Opus, generated with ffmpeg via GStreamer):

![Servo playing a synthetic video test pattern at timestamp 00:00:00.367](images/servo-video-test.png)

The video frame rendered in the page with its timestamp overlay, confirming the GStreamer media
path works for royalty-free WebM. H.264/AAC were not installed on this machine
(`gst-libav`/`gst-plugins-bad` missing). **MSE, EME/DRM, and WebCodecs are not implemented in
Servo** (no such APIs in the tree as of 2026-12-29), so streaming and protected content are out
of scope for now.

## Caveats

- **Software rendering inflates memory**, especially for headed runs (compositor textures, GL/Vulkan
  software drivers). Chrome headed and Servo headed both paid this cost; real-GPU numbers will
  differ. Headless Servo/Chrome may also use software rasterization.
- **One page, one run each, fresh profile.** Real sites dominate memory with their own DOM/JS/
  images/media; these numbers measure the browser's fixed cost, which is exactly the user's
  complaint. Expect different numbers on a real desktop, with different fonts, GPUs, and caches.
- **PSS vs RSS:** shared memory (libraries, fonts, shared surfaces) is counted once in PSS and per
  process in summed RSS. Neither is "the" true number; both are reported so the comparison is
  transparent.
- **Servo sandbox mode (`-M -S`)** did not render a screenshot in this environment, so it is not
  included. The `-S` alone run rendered. Sandboxing needs dedicated validation on real desktops.
- **Chrome spawns many helper processes by design**; our fresh-profile run includes its GPU,
  network, utility, audio, and renderer processes and is not tuned to minimize memory.
- **Servo is pre-1.0 nightly**; memory and behavior can change between builds.

## Vendor-reported performance (Servo 0.9.0 release notes)

Not measured by us, included for trajectory on the Speedometer 3.1 browser benchmark:

- Score: **7.66 → 11.84** from 0.6.0 (September) to 0.9.0 (+55%).
- Time per iteration: **10.65 s → 2.68 s** (~4× faster).
- Memory during the benchmark: average **2,833 MB → 1,063 MB**, peak **4,883 MB → 1,255 MB**.

This shows both the improvement and the remaining gap: Servo is far leaner than Chrome at idle,
but on JS-heavy workloads it is still slower than the tier-1 engines and uses substantial memory
while running heavy benchmarks. "Fast" for this project should mean startup/navigation/memory
discipline first, then site-specific performance work.

## Binary size (side note)

| Artifact | Size |
|---|---:|
| `servo-x86_64-linux-gnu.tar.gz` (nightly 2026-12-28) | 51.2 MB (48.8 MiB) |
| extracted `servoshell` binary | 139.6 MB (133.1 MiB; uncompressed, likely includes extra symbols) |
| Blitz Linux x86_64 AppImage | 17.4 MB (16.6 MiB) |

A custom release profile (LTO, `codegen-units=1`, strip, optional features off) should shrink
the Servo binary considerably; this is a Phase 0/1 optimization target.
