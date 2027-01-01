#!/usr/bin/env bash
# Single verification gate for the rowser repository.
# Extend this as the workspace grows; never weaken it just to make a change pass.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

echo "== repository sanity =="
git rev-parse --is-inside-work-tree >/dev/null 2>&1 || {
  echo "verify: not inside a git work tree" >&2
  exit 1
}

python3 - <<'PY'
"""Check relative Markdown links and Python syntax without leaving artifacts."""
import ast
import pathlib
import re
import sys

root = pathlib.Path(".")
errors = []

for path in sorted(root.rglob("*.md")):
    if any(part in {".pi-web", "target", ".git"} for part in path.parts):
        continue
    text = path.read_text(encoding="utf-8")
    for match in re.finditer(r"\]\(([^)]+)\)", text):
        target = match.group(1).strip()
        if target.startswith(("http://", "https://", "mailto:", "#")):
            continue
        relative = target.split("#", 1)[0]
        if not relative:
            continue
        if not (path.parent / relative).exists():
            errors.append(f"{path}: broken link {target!r}")

ast.parse(pathlib.Path("bench/measure_tree.py").read_text(encoding="utf-8"))

if errors:
    print("\n".join(errors), file=sys.stderr)
    sys.exit(1)
print("docs links and Python syntax OK")
PY

bash -n bench/make_video.sh
echo "bench shell syntax OK"
bash -n scripts/wpt.sh
echo "wpt harness shell syntax OK"

echo "== cargo fmt =="
cargo fmt --all -- --check

# Workspace lints (unsafe_code/missing_docs deny) are enforced by clippy below.
echo "== cargo clippy =="
cargo clippy --workspace --all-targets -- -D warnings

echo "== cargo test =="
cargo test --workspace

echo "== cargo build =="
cargo build --workspace

# Headless smoke: the app binary must run without a display (Phase 0 exit).
echo "== smoke =="
cargo run --quiet -p rowser-app -- --smoke

# Windowed smoke: the app must open a real winit window and exit cleanly.
# Runs under Xvfb when available (Phase 0 exit: "gate runs and passes on an
# empty window"); a visible SKIP is the honest fallback on machines without it.
echo "== windowed smoke =="
if command -v xvfb-run >/dev/null 2>&1; then
  xvfb-run -a cargo run --quiet -p rowser-app -- --exit-after 1000
else
  echo "windowed smoke: SKIPPED (xvfb-run not available)" >&2
fi

# Windowed real content (leg 17, D36): the windowed path must present a real
# HTML file through the content pipeline (parse -> style -> layout ->
# display list -> raster) when given one as a positional argument. The
# site-smoke harness below passes every fixture this way as well.
echo "== windowed real content =="
if command -v xvfb-run >/dev/null 2>&1; then
  xvfb-run -a cargo run --quiet -p rowser-app -- fixtures/site-smoke/styles.html --exit-after 500
  # Scroll path (leg 18, D37): a page taller than the canvas must present
  # its scrolled view — initial --scroll offset through the clamp, the
  # translate+raster seam, and the upload — under the bounded lifecycle.
  scroll_dir="$(mktemp -d)"
  cat >"$scroll_dir/tall.html" <<'HTML'
<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<title>Tall</title>
<style>body { margin: 0 } div { width: 640px; height: 200px; background: #cdf }</style>
</head>
<body>
<div></div>
<div></div>
<div></div>
<div></div>
</body>
</html>
HTML
  xvfb-run -a cargo run --quiet -p rowser-app -- "$scroll_dir/tall.html" --exit-after 500 --scroll 250
  rm -rf "$scroll_dir"
else
  echo "windowed real content: SKIPPED (xvfb-run not available)" >&2
fi

# Site-smoke harness: every local fixture slot runs two dimensions (leg 19,
# D38): the bounded windowed lifecycle with the fixture as the page to
# present (leg 17, D36), and a headless content check — `--render` to the
# D24 gate canvas, decoded and evaluated against the fixture's committed
# pixel expectations plus the canvas-size baseline. The harness must exit 0
# (all fixtures passed both dimensions). Under Xvfb like the windowed smoke
# (the app opens a window per fixture; the content dimension is headless).
echo "== site-smoke =="
if command -v xvfb-run >/dev/null 2>&1; then
  xvfb-run -a cargo run --quiet -p rowser-smoke -- --exit-after 300
else
  echo "site-smoke: SKIPPED (xvfb-run not available)" >&2
fi

# Headless screenshot: render the placeholder page to a PNG and compare it
# byte-for-byte against the committed reference (docs/decisions.md D24). The
# CPU-rasterizer path is deterministic, so no display is needed; any change to
# rendering or encoding must consciously refresh the reference fixture.
echo "== screenshot reference =="
screenshot_dir="$(mktemp -d)"
trap 'rm -rf "$screenshot_dir"' EXIT
cargo run --quiet -p rowser-app -- --screenshot "$screenshot_dir/shot.png"
cmp "$screenshot_dir/shot.png" fixtures/screenshots/sample-page.png

# Real-content render (leg 16, D35): the same deterministic pipeline over the
# site-smoke box-model fixture (parse -> style -> layout -> display-list glue
# -> rasterize), byte-compared against its committed reference. This is the
# first gate check that real content reaches pixels end to end.
echo "== real-content render =="
cargo run --quiet -p rowser-app -- --render fixtures/site-smoke/styles.html "$screenshot_dir/styles.png"
cmp "$screenshot_dir/styles.png" fixtures/screenshots/styles-page.png

echo "verify: OK"
