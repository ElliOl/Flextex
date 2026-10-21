#!/bin/bash
# Build Flextex for macOS + Windows and zip it for sharing.
#   ./release.sh   ->  dist/Flextex-Windows-<version>.zip  (exe + README + manual + sample photo)
#                      dist/Flextex-mac-<version>.zip   (Rust source + Flextex.app launcher + manual, no build output)
# Needs: Homebrew Rust (mac build), rustup with the x86_64-pc-windows-gnu target, and mingw-w64:
#   brew install rust mingw-w64
#   curl https://sh.rustup.rs -sSf | sh -s -- -y --no-modify-path --profile minimal
#   ~/.cargo/bin/rustup target add x86_64-pc-windows-gnu
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
APP="$ROOT/app"
DIST="$ROOT/dist"
VER="$(sed -n 's/^version = "\(.*\)"/\1/p' "$APP/Cargo.toml" | head -1)"   # the app version, from Cargo.toml
WINCARGO="$HOME/.cargo/bin/cargo"

command -v x86_64-w64-mingw32-gcc >/dev/null || { echo "missing mingw-w64: brew install mingw-w64"; exit 1; }
[ -x "$WINCARGO" ] || { echo "missing rustup cargo at $WINCARGO (see header)"; exit 1; }

cd "$APP"
echo "== macOS build"
cargo build --release
echo "== Windows build"
# pin rustup's compiler: a bare `rustc` on PATH may be Homebrew's, which has no Windows std
WINRUSTC="$("$HOME/.cargo/bin/rustup" which rustc --toolchain stable)"
RUSTC="$WINRUSTC" CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
  "$WINCARGO" +stable build --release --target x86_64-pc-windows-gnu --target-dir target-win

echo "== package"
W="$DIST/Flextex-Windows"
rm -rf "$W" && mkdir -p "$W"
x86_64-w64-mingw32-strip -o "$W/flextex.exe" target-win/x86_64-pc-windows-gnu/release/flextex.exe
sed 's/$/\r/' "$ROOT/packaging/README-Windows.txt" > "$W/README.txt"   # CRLF for Notepad
[ -f "$ROOT/packaging/sample_sage_leather.jpg" ] && cp "$ROOT/packaging/sample_sage_leather.jpg" "$W/"
python3 "$ROOT/packaging/build_manual.py" "$W"   # Flextex-Manual.html (images inside) + flextex-demo.mp4
rm -f "$DIST"/Flextex-Windows-*.zip "$DIST"/Flextex-source-*.zip "$DIST"/Flextex-mac-*.zip
(cd "$DIST" && zip -qr "Flextex-Windows-$VER.zip" Flextex-Windows)
# macOS source + double-click launcher (Rust app only: no Python prototype, no build output)
M="$DIST/stage/Flextex"
rm -rf "$DIST/stage" && mkdir -p "$M"
rsync -a --exclude target --exclude target-win --exclude .git --exclude .DS_Store "$APP" "$M/"
rsync -a "$ROOT/Flextex.app" "$ROOT/release.sh" "$ROOT/packaging" "$M/"
cp "$ROOT/packaging/README-Mac.md" "$M/README.md"
python3 "$ROOT/packaging/build_manual.py" "$M"
printf "dist/\napp/target/\napp/target-win/\n" > "$M/.gitignore"
(cd "$DIST/stage" && zip -qry "$DIST/Flextex-mac-$VER.zip" Flextex -x "*.DS_Store")
rm -rf "$DIST/stage"
ls -lh "$DIST"/*.zip
