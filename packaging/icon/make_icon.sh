#!/bin/bash
# Regenerate the app icons from make_icon.swift:
#   Flextex.app/Contents/Resources/Flextex.icns  (macOS)
#   app/assets/flextex.ico, app/assets/icon.png   (Windows exe + window icon)
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"; ROOT="$HERE/../.."
T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT
swift "$HERE/make_icon.swift" "$T/png"
S="$T/Flextex.iconset"; mkdir -p "$S"
for n in 16 32 128 256 512; do
  cp "$T/png/icon_$n.png" "$S/icon_${n}x${n}.png"
  cp "$T/png/icon_$((n * 2)).png" "$S/icon_${n}x${n}@2x.png"
done
iconutil -c icns "$S" -o "$ROOT/Flextex.app/Contents/Resources/Flextex.icns"
cp "$T/png/icon_256.png" "$ROOT/app/assets/icon.png"
python3 -I - "$T/png" "$ROOT/app/assets/flextex.ico" <<'PY'
import struct, sys
d, out = sys.argv[1], sys.argv[2]
sizes = [16, 32, 48, 64, 128, 256]
imgs = [open(f"{d}/icon_{s}.png", "rb").read() for s in sizes]
head = struct.pack("<HHH", 0, 1, len(sizes))
off = 6 + 16 * len(sizes)
ents = b""
for s, b in zip(sizes, imgs):
    ents += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(b), off)
    off += len(b)
open(out, "wb").write(head + ents + b"".join(imgs))
PY
echo "icons written"
