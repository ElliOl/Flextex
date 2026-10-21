# Flextex app

Desktop app (Rust + egui) that turns a close-up photo of a material into a tileable PBR material for KeyShot.
It runs on macOS and Windows and needs no GPU-specific code. The preview is a small built-in ray tracer.

## Build & run

```bash
cargo run --release
```

On Windows, install Rust from https://rustup.rs, then run the same command. That produces `target\release\flextex.exe`.
HEIC photos open directly on macOS (via the system's `sips`). On Windows, export them as JPG or PNG first.

Headless use, for batches or scripting:

```bash
cargo run --release -- --cli photo.jpg out_dir --kind leather --color 9CAF88 --res 2048 --name sage_leather
```

Several photos before the output folder switch to multi-light capture (see below). Lights are auto-detected
unless given: `--lights 0,90,180@30,auto` sets each photo's light direction (degrees, `az` or `az@elevation`),
`--elev 40` sets the default lamp height, and `--depth 0.4` overrides the measured relief depth:

```bash
cargo run --release -- --cli shot1.jpg shot2.jpg shot3.jpg shot4.jpg out_dir --color 9CAF88 --name sage_leather
```

`--kind` takes any material type name: leather, fabric, velvet, wood, stone, ceramic, plasticmatte, plasticgloss,
rubber, paint, powdercoat, carpaint, anodized, metal, chrome, clear, translucent, emissive, paper, other.

## Workflow

A step-by-step manual with screenshots for coworkers is in [`../docs/manual/`](../docs/manual/index.html).

1. **Open or drop a photo.** A short setup asks what the material is (pre-selected when the photo makes it clear,
   shown as *Looks like: …*), where its color comes from, and how big it is. The size is given either as the real
   width of the crop square (*Crop width*) or as the size of one bump, cell or thread (*Grain size*); the start value
   comes from the type's typical grain, and a ruler in the photo makes it exact. Resizing or turning the square keeps
   the scale.
2. **The material type sets every default.** That covers roughness range, relief depth, metalness, coat, transmission
   (clear), subsurface (translucent), sheen (fabric) and emission. The side panel shows only the few settings that
   matter for that type (e.g. *Lacquer* for wood, *Polish* for stone and terrazzo, *Metallic yarn* for fabric,
   *Subsurface* for translucent); everything else is under *Advanced properties*. *Lacquer*, *Polish* and *Glaze* are
   the clear coat under each trade's name; once it's on, its thickness runs from *Thick* (a smooth layer over the
   texture) to *Thin* (the coat follows the texture, so the material itself looks glossy). Once it's thin, a *rougher*
   balance (*Peaks* / *Crevices*) sets which part of the coat is rougher. A muted red dot on a section title
   marks a section holding a setting that differs from its default; a small reset arrow appears after that setting.
   Changing the type takes its defaults right away until you've tuned something; after that *Reset* loads them.
3. **Get the color right.** *From photo* keeps all of its colors (terrazzo, wood, prints): use *White point* and
   click something white or gray on the photo to remove a color cast, then *Color variation*, *Brightness* and
   *Saturation*. The *Advanced* group under *Color* has *Before* (bypass), contrast, hue, levels with a histogram,
   per-hue *Color ranges*, *Recolor*, blur and sharpen. *Known color* instead locks the average to a hex value from a
   swatch or spec sheet, keeping the photo's variation around it.
4. **Tweak and watch the preview.** The tool island along the top holds undo / redo, the three views (Preview,
   Photo & crop, Maps) and each view's own tools: ball / cube, object size, lighting, floor, levels (exposure, lights,
   environment) and ruler on the preview; auto crop, grid lines and the white point on the photo; plus the light /
   dark theme. Tools with a corner mark open a menu. On *Photo & crop*, drag the square (or its corner handles) to
   choose the area; the flat swatch beside it shows the result repeated (scroll to zoom, *6 × 6* to spot repeats,
   *Fit*, *1:1*). *Rotation* in *Tiling & crop* turns the square (guides show while you adjust it) so a weave or grid
   runs straight; *Straighten* measures the angle, and a fabric that's clearly off is straightened once automatically
   (undo turns it back). Drag on the preview to move the light; past the faint ring puts it behind the object.
   *Tiling & crop* opens when you switch to *Photo & crop*. A wide window shows the preview and the photo side by
   side; a narrow one folds the island's sliders into its menus. Explanations live in tooltips: hover any control.
5. **Export.** Name, resolution (1K / 2K / 4K for a tile; 2K / 4K / 8K for a large texture, where the tooltip says
   which one matches the photo's detail) and *Formats*. Everything in the UI goes into the files.

| Export | Use in KeyShot |
|---|---|
| `<name>_u3m/<name>.u3m` | Library › Materials › Import (the `.mtl .kmp .axf .u3m` dialog). Keep it in its folder. |
| `<name>.glb` | File › Import. A 30 cm plane carrying the full material, including glTF coat/transmission/sheen/emission extensions. |
| PNG set | Material Graph by hand: basecolor, normal_gl (or normal_dx), roughness, ao, 16-bit height, metallic, ORM. |
| `<name>.mtlx` | MaterialX with an OpenPBR Surface, for other tools. |
| `<name>_settings.json` | The settings used, for reproducing the material. |

U3M has no emission slot, so use the .glb or .mtlx for emissive materials. Displacement is left out of the U3M by
default (tick *with displacement* under *Formats* to add it). *Depth (mm)* drives the normal strength and the height map's range.
A coat that isn't fully thick gets a coat normal: `textures/<name>_coat_normal.png` in the U3M (the normal's tilt
baked at the coat's strength), `clearcoatNormalTexture` in the .glb and `geometry_coat_normal` in the .mtlx.
A coat rougher on its peaks or crevices adds `<name>_coat_roughness.png` (U3M `clearcoat_roughness`, glTF
`clearcoatRoughnessTexture`, MaterialX `coat_roughness`).
CLI: `--coat-texture 0..1` (0 = thick, 1 = thin), `--coat-rough-spread -0.5..0.5` (crevices minus peaks).

## Repeat modes

**Tiling & crop** in the side panel picks how the texture is laid out, next to the crop size:

| Mode | What it is | Best for |
|---|---|---|
| **Seamless tile** | The crop itself, edges blended (*Seam blend* 2–75 % of the crop) | Most faithful up close; small parts |
| **Large** (from photo patches) | One big texture quilted from the photo along hidden seams | Big surfaces where real detail matters |
| **Procedural** (from photo statistics) | Generated to match the photo's spectrum, depth distribution and color; exactly periodic | No seams or patches at any size; very even surfaces |

Procedural uses random-phase synthesis with one noise field shared by height, tone and color (so grooves stay as dark
as in the photo), then matches the height histogram (*Groove sharpness*; *Grain* / *Fleck sharpness* for wood and
stone). It keeps grain size and depth but not individual cells or occasional creases, so it reads slightly softer than
the photo. CLI: `--procedural 300`.

On top of the statistics it builds a **Structure**, picked by the material type and changeable in *Tiling & crop*:
*Plain*, *Wood grain*, *Woven lattice*, *Pebbled cells* (leather) or *Flecks* (stone, terrazzo). Wood grain adds
*Grain lines*, *Growth rings* and *Ring waviness* (0 = straight, quarter-sawn; higher = flat-sawn arcs); pebbled cells
add *Cell strength*; a woven lattice adds *Weave regularity* and *Mottling* (heathered or slubbed yarn); flecks add
*Fleck amount* (how many chips). The defaults are the tuned look, and *Reset* brings them back. CLI: `--structure grain`.

### Large (from photo patches)

A small tile repeats every few centimeters, which shows on big surfaces. This mode grows one
texture covering a real area (e.g. 300 mm for a seat panel) from patches of the photo, so nothing repeats inside it.

- It works on the recovered surface (height, tone, color) before the maps are made, so normal, roughness, AO, height
  and base color all line up.
- Patches are matched on their overlaps and joined along minimum-error seams (image quilting), then the edges are
  wrapped the same way, so the big texture still tiles seamlessly if an object is larger than its coverage.
- **Variation** picks a different arrangement. **Allow 180° turns** adds variety; turn it off for directional
  materials (wood, weaves, brushed metal). **Source area** sets how much of the photo around the crop is used.
- Exports go up to 8192 px. The panel shows the photo's detail (mm per pixel) against the export's, so you can pick
  a size that keeps the grain sharp without wasting space. Everything downstream (color adjust, export formats) is
  unchanged; the exported size is the coverage.
- CLI: `--unique 300 --seed 2 --res 4096`.

Best for random materials: leather, stone, concrete, plaster, paper. Truly periodic ones (weaves, knurling,
perforations) are better as tiles.

## Multi-light capture (photometric stereo)

A single photo only shows slopes along its light, so detail across the light has to be guessed. With 3–6 photos of the
same spot, each lit from a different side, Flextex measures the surface instead: true normals, the color without
shading, and the depth of the relief in millimeters. Use **Multi-light** (or drop several files at once).

**How to shoot it**

1. **Fix the phone.** Put it on a tripod or a stack of books, pointing straight down at the material, and keep it
   there for every shot. Use the self-timer or a remote (volume button on earbuds) so tapping doesn't nudge it.
   Lock focus and exposure (long-press on the screen on iPhone / Android) so all shots match. Alignment absorbs a few
   pixels of jitter, but only with 4+ photos and only shifts, not rotation or zoom.
2. **One light, in a dark room.** Switch off the room lights and close the blinds. Use one small lamp: a phone torch,
   a desk lamp or an LED panel. Its color doesn't matter (*White point* or a known color corrects it later), but it
   must be the same lamp for every shot.
3. **Move only the light.** Put the lamp about 1 m from the sample, at roughly 45° height (as high as it is far
   away), and take one shot from each side: right, bottom, left, top. Four shots 90° apart is the standard set.
   5–6 shots (add the diagonals) make it more robust, especially on glossy materials. Keep the lamp height similar
   between shots. A lower lamp (25–35°) brings out shallow grain, but casts more shadow.
4. **No flash, no HDR, no portrait mode.** They change the lighting or blend shots. Shoot JPG or HEIC at
   full resolution.
5. **Keep the sample flat and still,** and fill the frame with it. A ruler at the edge of the frame helps you set the
   crop width later.

**What you see in the app**

- The **Lights** panel lists each photo with a thumbnail, the detected direction (*from* angle, 0° = from the right,
  90° = from the bottom of the photo) and lamp height, and the alignment shift. Tick *Override* to type the direction
  yourself if a detection looks wrong. The *Photo & crop* tab draws one numbered arrow per light.
- The **PHOTOMETRIC · fit x%** badge is how far the photos are from "one color + one surface tilt per pixel"
  (relative RMS). Under ~6% (green) is a good capture. Higher means a light direction is off, the camera moved, or
  the surface is glossy. With exactly 3 photos the fit is always exact, so there is nothing to check: shoot a 4th.
- **Depth** starts at the measured relief (6σ in mm). It depends on your scale setting and on the lamp height. The
  height setting fixes the average; the relative heights of the lights are fitted.
- Shadows and highlights are rejected per pixel (the darkest/brightest samples, as long as 3 remain), so glossy
  leather works, but very shiny or metallic surfaces still break the model. Directions are detected from the
  shading's orientation, plus the lamp's brightness falloff across the frame to tell which end is lit, and are then
  refined by the fit.

Everything after the solve (seamless tiling, maps, all exports) is the same as for a single photo. The single-photo
path is unchanged.

## Code map

- `pipeline.rs`: photo → delighting → seamless tile → height (shape-from-shading + cavity) → maps. Cached in stages.
- `photometric.rs`: multi-light capture: alignment, light detection, per-pixel photometric stereo with shadow/highlight
  rejection, Frankot–Chellappa height. Plugs into `pipeline.rs` as stage A/B. `cargo test --release photometric`
  renders a known surface under 4 lights and checks the recovered normals (< 5°; about 0.7° in practice).
- `material.rs`: material types and OpenPBR-style properties.
- `synth.rs`: large textures: quilting with min-cut seams and wrap-around edges, and procedural random-phase
  synthesis with histogram matching.
- `icons.rs`: Lucide icon glyphs (bundled font `assets/lucide.ttf`, ISC license in `assets/LUCIDE_LICENSE`). No emoji
  fonts are loaded.
- `grade.rs`: base-color adjustments (levels, contrast, hue/saturation, 8-band HSL, colorize, blur, sharpen).
- `app/panel.rs`: the side panel (per-type settings, Advanced, sections that follow the active tab).
- `theme.rs`: the color system (Radix Gray, a sage accent, light and dark). `widgets.rs`: segmented controls,
  soft / ghost / primary buttons, sections, the tool island, changed dots.
- `preview.rs`: analytic ray tracer for the viewport: sphere or hovering cube, 6 light rigs with soft shadows, 6 floors
  (incl. reflective), scale ruler; GGX, coat, transmission, subsurface glow, sheen, emission, mipmaps.
- `export.rs`: PNG, U3M 1.1/1.0 + U3MA, glTF binary, MaterialX.
- `worker.rs`: background processing and render threads ("latest request wins").
- `app.rs`: UI. `FLEXTEX_AUTOTEST="<photo>;<dir>"` drives it end to end and saves screenshots plus an export
  (`"<a.jpg>|<b.jpg>|<c.jpg>;<dir>"` for a multi-light set).
