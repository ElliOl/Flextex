# Flextex

Turns a close-up photo of a material into a tileable PBR material for KeyShot. You get U3M for
Import Material, a glTF .glb, PNG maps for the Material Graph, and MaterialX/OpenPBR.

## Run it

1. **Install Rust once:** `brew install rust`. No Homebrew? Use `curl https://sh.rustup.rs -sSf | sh` instead.
2. **Double-click `Flextex.app`.** The first launch builds the app, which takes a few minutes and needs internet.
   You'll see a "Building…" notification. After that it opens in seconds, and it rebuilds automatically whenever
   the code in `app/` changes.

If macOS says the app "can't be opened" or "is damaged": that's Gatekeeper reacting to a downloaded, unsigned
launcher. Right-click `Flextex.app` › **Open** › **Open**, or run this once in Terminal:

```bash
xattr -dr com.apple.quarantine /path/to/Flextex
```

Keep `Flextex.app` next to the `app/` folder; the launcher builds and runs what's in there. You can drag it to the
Dock. If a build fails, it shows the error and opens the last version that worked (log:
`~/Library/Logs/Flextex-build.log`).

From Terminal instead: `cd app && cargo run --release`

## Use it

1. **Open or drop a photo** (HEIC, JPG, PNG or TIFF), and answer three questions: material type, real colour, grain size.
2. **Tweak with the sliders and the preview.** Drag on the preview to move the light.
   - **Photo & crop:** drag the square to move it, drag a corner to resize. Beside the photo, a flat swatch shows
     the current result repeated (3 × 3 tiles, or 2 × 2 of a large texture) with optional **Grid lines**.
   - **Ball / Cube** only sizes the preview object.
   - **Texture tile (mm)** is exported.
   - Try different light rigs and floors.
   - Changing the type keeps your settings; **Reset** loads that type's defaults.
   - **Colour adjust** edits the colour map like an image editor: exposure, contrast, hue, saturation,
     vibrance, Levels (with a histogram), per-colour HSL, colorize, blur and sharpen. *Bypass* shows before/after.
   - **Repeat & crop** (near the top): *Seamless tile*, *Large, from photo patches* (one big texture with no
     repeats), or *Procedural* (generated from the photo's statistics: no seams or patches at any size).
     **New variation** shuffles the large modes.
   - Cmd+Z / Shift+Cmd+Z undo and redo.
3. **More faithful:** shoot 4 photos of the same spot from a fixed phone, moving one lamp around it, and use
   **Open multiple photos…**. See `app/README.md` for how to shoot them.
4. **Export…** Then in KeyShot: Library › Materials › Import › `<name>_u3m/<name>.u3m`, or File › Import the `.glb`.

`app/README.md` has the details: every export format, the command-line mode, and a code map.

## Building the Windows exe

`./release.sh` builds macOS + Windows and writes the zips to `dist/`. Its header lists the one-time setup
(mingw-w64 and a rustup toolchain for the Windows target).
