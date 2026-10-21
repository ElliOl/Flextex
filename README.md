# Flextex

> **The desktop app lives in [`app/`](app/README.md)** (Rust + egui, macOS and Windows): setup prompts, material types,
> live sliders, ray-traced preview, and KeyShot-ready export. **New to it? Start with the
> [manual](docs/manual/index.html)** (screenshots, every setting, a narrated demo video).
> `flextex.py` below is the original prototype.

Turns one close-up photo of a surface into a tileable PBR texture set for KeyShot (and any other PBR renderer).

```bash
.venv/bin/python flextex.py photo.HEIC -o out/my_material --name my_material --color 9CAF88
```

Useful flags: `--color` (true colour as sRGB hex; recommended because phone white balance is unreliable),
`--tilt` (bump strength, in degrees of RMS slope), `--grain-mm` / `--tile-mm` (real-world scale),
`--sfs-mix`, `--iso`, `--denoise` (height recovery), `--debug` (writes a photo-vs-recovered-surface comparison).

## Output (`out/<name>/`)

| file | use |
|---|---|
| `_basecolor.png` | Base Color (sRGB) |
| `_normal_gl.png` | Normal map, OpenGL / Y+ (the glTF convention) |
| `_normal_dx.png` | Normal map, DirectX / Y− (try this if the bumps look inverted) |
| `_roughness.png` | Roughness (white = rough) |
| `_metallic.png` | Metalness (all black) |
| `_ao.png` | Ambient occlusion |
| `_height.png` | 16-bit height (for bump/displacement) |
| `_orm.png` | Packed AO / Roughness / Metal (glTF) |
| `_u3m/<name>.u3m` | **KeyShot: Import Material.** U3M 1.1 (open spec), with textures/ and preview beside it, real-world scale set |
| `_u3m1.0/<name>.u3m` | Same in U3M 1.0, in case an older KeyShot rejects 1.1 |
| `.u3ma` | U3M 1.1 packed as one archive (Browzwear, CLO, etc.) |
| `.glb` | 30 cm sample plane with the material embedded; KeyShot 2025.3+ imports glTF materials into the Material Graph |
| `.mtlx` | MaterialX + OpenPBR Surface, for other tools |
| `_info.json` | what was measured: crop, light direction, grain size, tile size |

## KeyShot

**Import Material (recommended):** in the Library's Materials tab, use Import (the dialog that lists
`.mtl .kmp .axf .u3m`) and pick `out/<name>/<name>_u3m/<name>.u3m`. Keep it inside its folder; it loads
`textures/` from beside it. Base colour, roughness and normal map come in wired up, sized to the real
tile (≈58 mm for the sage leather). If it's refused, try the file in `_u3m1.0/`.

**Model import:** File › Import (not the material dialog) also takes `<name>.glb`, a 30 cm plane with the material on it.

**Manual (Material Graph):**
1. Create a material, set its type to **Advanced** (or **Metalness**), and open the **Material Graph**.
2. Drag in the PNGs as texture nodes: basecolor → Diffuse/Base Color, roughness → Roughness,
   normal_gl → Bump (set the type to Normal Map), and optionally ao.
3. In each texture node, set the same size, one tile ≈ `tile_size_mm` from `_info.json`.
4. If the grain looks pushed in rather than raised, use `normal_dx` (or flip green in the normal node).
