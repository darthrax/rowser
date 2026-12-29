# Benchmarks

Quick, repeatable checks for the two questions that drive this project:

1. **How much memory does a browser need for a trivial page?**
2. **Does audio/video playback work?**

The results from 2026-12-29 are written up in [../docs/benchmarks.md](../docs/benchmarks.md).

## Files

| File | Purpose |
|---|---|
| `hello.html` | 121-byte hello-world page (`<h1>Hello, world!</h1>`). |
| `video.html` | Page with an autoplaying, muted, looping `<video src="test.webm">`. |
| `make_video.sh` | Generates `test.webm` (6 s, 640×360, VP8 + Opus) with ffmpeg. |
| `measure_tree.py` | Samples PSS/RSS for a command and all of its descendants over a time window. Linux only. |

## `measure_tree.py`

```text
python3 measure_tree.py [--wait SECONDS] [--interval SECONDS] [--json] -- CMD...
```

- Runs `CMD` in a new session, samples `/proc/<pid>/smaps_rollup` for the whole process tree every
  `--interval` seconds (default 0.25 s) for `--wait` seconds (default 12 s), then kills the
  process group.
- Reports **peak PSS** (proportional set size: shared pages divided by their sharers — the best
  single number for system memory impact), **peak summed RSS** (what `ps`/`top` tend to show;
  overcounts shared pages), and the peak process-count.
- `--json` prints machine-readable output for CI.

**Caveats:** software rendering (Xvfb/llvmpipe/lavapipe/SwiftShader) inflates compositor/GPU
memory; results vary with fonts, profiles, caches, and background services. Treat numbers as
directional, not as a formal benchmark. When running through `xvfb-run`, the Xvfb process itself
adds roughly 17–18 MiB PSS and ~66 MiB RSS to the tree — subtract it when comparing "app only".

## Typical commands

```bash
# Servo nightly (download from https://servo.org/download/, extract, then:)
./servo/servoshell --headless --exit -o hello.png "file://$PWD/hello.html"  # sanity check
python3 measure_tree.py --wait 12 -- ./servo/servoshell --headless "file://$PWD/hello.html"
python3 measure_tree.py --wait 12 -- ./servo/servoshell --headless -M "file://$PWD/hello.html"

# Servo with a real window under a virtual X server (force X11: unset Wayland vars!)
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET \
  python3 measure_tree.py --wait 12 -- \
  xvfb-run -a -s "-screen 0 1280x900x24" ./servo/servoshell "file://$PWD/hello.html"

# Blitz browser (download the Linux x86_64 AppImage from https://blitz.is/downloads)
./blitz.AppImage --appimage-extract
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET \
  python3 measure_tree.py --wait 14 -- \
  xvfb-run -a -s "-screen 0 1280x900x24" ./squashfs-root/AppRun "file://$PWD/hello.html"

# Google Chrome (fresh profile)
python3 measure_tree.py --wait 15 -- google-chrome --headless=new \
  --no-first-run --no-default-browser-check --user-data-dir=/tmp/chrome-bench-profile \
  "file://$PWD/hello.html"
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET \
  python3 measure_tree.py --wait 15 -- \
  xvfb-run -a -s "-screen 0 1280x900x24" google-chrome --no-first-run \
  --no-default-browser-check --user-data-dir=/tmp/chrome-bench-profile2 \
  --window-size=1280,900 "file://$PWD/hello.html"
```

Important: when launching a GUI app under Xvfb from a Wayland session, unset `WAYLAND_DISPLAY`
and `WAYLAND_SOCKET`; otherwise winit-based apps (Servo, Blitz) may connect to the real Wayland
session instead of Xvfb.

## Media smoke test

```bash
./make_video.sh          # writes test.webm
# Servo headed under Xvfb, then capture the X root window after ~7 s:
Xvfb :98 -screen 0 1280x900x24 &
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET DISPLAY=:98 ./servo/servoshell "file://$PWD/video.html" &
sleep 7
DISPLAY=:98 import -window root servo-video.png    # ImageMagick `import`
```

On Linux, Servo needs GStreamer (`gst-plugins-base`, `-good`, `-bad`, `-ugly`, `-libav`) to be
installed. Only the royalty-free path (VP8/VP9/AV1, Opus/Vorbis) is tested by `make_video.sh`.
H.264/AAC requires `gst-libav` or platform decoders and patent-licensing review before shipping.
