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

**Open `Flextex-Manual.html`** (next to this README) for the manual: every setting, with screenshots. Keep
`flextex-demo.mp4` beside it to play the narrated demo video.

1. **Open or drop a photo** (HEIC, JPG, PNG or TIFF), and answer three questions: what the material is, where its
   color comes from (*From photo* or a *Known color* hex), and how big it is (crop width or grain size, in mm).
2. **Tweak with the side panel and the preview.** Drag on the preview to move the light. Hover any control for a
   short explanation.
   - **Photo & crop:** drag the square to move it, drag a corner to resize. Keep it on clean material: edges,
     seams and grooves inside it repeat as stripes. Beside the photo, a flat swatch shows the current result
     repeated, with optional grid lines, *6 × 6*, *Fit* and *1:1* zoom.
   - **Tiling & crop:** *Seamless tile*, *Large* (from photo patches: one big texture with no repeats), or
     *Procedural* (generated from the photo's statistics: no seams or patches at any size). *Rotation* and
     *Straighten* line a weave or grid up with the square. **New variation** shuffles the large modes.
   - **Size** (crop width or grain size) is exported; the **Ball / Cube** size in the tool island only sizes the
     preview object.
   - Try different light rigs and floors in the tool island.
   - Changing the type keeps your settings; **Reset** loads that type's defaults. A red dot on a section title
     means something in it was changed; the arrow after a setting resets it.
   - **Lacquer / Polish / Glaze** are the clear coat under each trade's name. Its thickness runs from *Thick* (a
     smooth layer over the texture) to *Thin* (the coat follows the texture, so the material itself looks glossy).
     Once it's thin, its *rougher* balance makes the tops or the grooves duller.
   - **Color › Advanced** edits the color map like an image editor: contrast, hue, levels (with a histogram),
     color ranges, recolor, blur and sharpen. *Before* shows the unadjusted color.
   - Cmd+Z / Shift+Cmd+Z undo and redo.
3. **More faithful:** shoot 4 photos of the same spot from a fixed phone, moving one lamp around it, and use
   **Multi-light**. See `app/README.md` for how to shoot them.
4. **Export…** Then in KeyShot: Library › Materials › Import › `<name>_u3m/<name>.u3m`, or File › Import the `.glb`.

`app/README.md` has the details: every export format, the command-line mode, and a code map.

## Building the Windows exe

`./release.sh` builds macOS + Windows and writes the zips to `dist/`. Its header lists the one-time setup
(mingw-w64 and a rustup toolchain for the Windows target).
