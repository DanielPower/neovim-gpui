#!/usr/bin/env bash
# Takes the screenshots in docs/images from the shots in shots/*.lua.
#
#   scripts/doc-screenshots/run.sh [shot ...]     # all shots by default
#
# Needs a built app (cargo build), nvim on PATH, an X display with a window
# manager in DISPLAY (Xvfb + openbox works), xdotool, ImageMagick's
# `import`, and Python with Pillow. DOC_DEPS is a folder holding a clone of
# tokyonight.nvim; DOC_SCHEME picks the colorscheme (tokyonight by default,
# "default" for Neovim's own). A shot's first line says how to crop it:
#   -- shot: crop=right|bottom|status|window [rect=x,y,w,h] [docks=left,right,bottom]
#            [file=path] [keys=text] [click=button,x,y] [hover=x,y] [scheme=name]
# (sizes in the window's 1280x800 logical pixels; see crop.py).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
out=${DOC_OUT:-$root/docs/images}
scheme=${DOC_SCHEME:-tokyonight}
suffix=${DOC_SUFFIX:-}
scale=${DOC_SCALE:-2}
mkdir -p "$out"
shots=("$@")
if [ ${#shots[@]} -eq 0 ]; then
  for f in "$here"/shots/*.lua; do shots+=("$(basename "$f" .lua)"); done
fi
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for shot in "${shots[@]}"; do
  spec=$(head -1 "$here/shots/$shot.lua" | sed -n 's/^-- shot: //p')
  file=$(sed -n 's/.*file=\([^ ]*\).*/\1/p' <<<"$spec")
  click=$(sed -n 's/.*click=\([^ ]*\).*/\1/p' <<<"$spec")
  keys=$(sed -n 's/.*keys=\([^ ]*\).*/\1/p' <<<"$spec")
  shot_scheme=$(sed -n 's/.*scheme=\([^ ]*\).*/\1/p' <<<"$spec")
  hover=$(sed -n 's/.*hover=\([^ ]*\).*/\1/p' <<<"$spec")
  # A fresh state folder each time, so saved layouts don't carry over.
  rm -rf "$tmp/xdg"; mkdir -p "$tmp/xdg/state/neovim-gpui" "$tmp/xdg/data" "$tmp/xdg/config"
  crop=$(sed -n 's/.*crop=\([^ ]*\).*/\1/p' <<<"$spec")
  docks=$(sed -n 's/.*docks=\([^ ]*\).*/\1/p' <<<"$spec")
  docks=${docks:-$crop}
  dock_open() { [[ ",$docks," == *",$1,"* ]] && echo true || echo false; }
  # Dock state for the shots' layout (a table, so it has no name).
  echo "{\"layouts\":{\"\":{\"left\":{\"open\":$(dock_open left),\"size\":280},\"right\":{\"open\":$(dock_open right),\"size\":360},\"bottom\":{\"open\":$(dock_open bottom),\"size\":260}}}}" \
    > "$tmp/xdg/state/neovim-gpui/layout.json"
  (cd "$root" && XDG_STATE_HOME=$tmp/xdg/state XDG_DATA_HOME=$tmp/xdg/data XDG_CONFIG_HOME=$tmp/xdg/config \
    DOC_SHOT=$shot DOC_SCHEME=${shot_scheme:-$scheme} GPUI_X11_SCALE_FACTOR=$scale \
    exec ./target/debug/neovim-gpui -u "$here/init.lua" ${file:+"$file"} >"$tmp/app.log" 2>&1) &
  pid=$!
  wid=
  for _ in $(seq 1 60); do
    wid=$(xdotool search --pid $pid 2>/dev/null | head -1 || true)
    [ -n "$wid" ] && break
    sleep 0.5
  done
  xdotool windowsize "$wid" $((1280 * scale)) $((800 * scale)) windowmove "$wid" 0 0
  sleep "${DOC_WAIT:-4}"
  if [ -n "$keys" ]; then
    xdotool mousemove $((400 * scale)) $((300 * scale)); xdotool type --delay 80 "$(printf '%b' "$keys")"; sleep 1
  fi
  if [ -n "$click" ]; then
    IFS=, read -r button x y <<<"$click"
    xdotool mousemove $((x * scale)) $((y * scale)); sleep 0.3; xdotool click "$button"; sleep 1
  fi
  if [ -n "$hover" ]; then
    IFS=, read -r x y <<<"$hover"
    xdotool mousemove $((x * scale)) $((y * scale)); sleep 1
  else
    xdotool mousemove 0 $((800 * scale - 1))
  fi
  import -window root "$tmp/full.png"
  python3 -I "$here/crop.py" "$tmp/full.png" "$out/$shot$suffix.png" "$spec" "$scale"
  kill $pid 2>/dev/null || true
  wait $pid 2>/dev/null || true
  echo "$shot$suffix.png"
done
