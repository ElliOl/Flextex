#!/usr/bin/env python3
"""Flextex: turn a single close-up photo of a surface into a tileable PBR texture set.

Pipeline
  1. Load (HEIC/JPEG/PNG), undo EXIF rotation, convert to linear light.
  2. Pick the sharpest, evenly-lit square region of the photo.
  3. Delight: separate low-frequency illumination from surface detail.
  4. Make the detail field seamless (variance-preserving overlap blend).
  5. Recover height: linear shape-from-shading along the estimated light
     direction, mixed with an isotropic cavity term (dark crevices = low).
  6. Derive normal (OpenGL + DirectX), AO, roughness, de-shaded base color.
  7. Export PNGs, a glTF (.glb) sample plane, and an OpenPBR MaterialX file.
"""
import argparse, json, struct, io, os, shutil, uuid, zlib, datetime
import numpy as np
from PIL import Image, ImageOps
from scipy import ndimage as nd

try:
    import pillow_heif
    pillow_heif.register_heif_opener()
except ImportError:
    pass


# ---------------------------------------------------------------- colour utils
def srgb_to_lin(a):
    return np.where(a <= 0.04045, a / 12.92, ((a + 0.055) / 1.055) ** 2.4)


def lin_to_srgb(a):
    a = np.clip(a, 0, 1)
    return np.where(a <= 0.0031308, a * 12.92, 1.055 * a ** (1 / 2.4) - 0.055)


LUMA = np.array([0.2126, 0.7152, 0.0722])


# ---------------------------------------------------------------- periodic helpers
def wrap_blur(a, sigma):
    return nd.gaussian_filter(a, sigma, mode="wrap")


def fft_resize(a, n):
    """Band-limited resize of a periodic 2D field to n x n (no seams, no ringing at edges)."""
    h, w = a.shape
    if (h, w) == (n, n):
        return a.copy()
    F = np.fft.fftshift(np.fft.fft2(a))
    out = np.zeros((n, n), complex)
    ch, cw = min(h, n), min(w, n)
    oy, ox = (n - ch) // 2, (n - cw) // 2
    iy, ix = (h - ch) // 2, (w - cw) // 2
    out[oy:oy + ch, ox:ox + cw] = F[iy:iy + ch, ix:ix + cw]
    return np.real(np.fft.ifft2(np.fft.ifftshift(out))) * (n * n) / (h * w)


def freq_grid(n):
    f = np.fft.fftfreq(n)
    return np.meshgrid(f, f)  # fx, fy (cycles / px)


# ---------------------------------------------------------------- steps
def load_linear(path):
    im = ImageOps.exif_transpose(Image.open(path)).convert("RGB")
    return srgb_to_lin(np.asarray(im, np.float32) / 255.0)


def choose_crop(lin, size):
    """Square window maximising focus (normalised Laplacian energy), avoiding dark falloff."""
    L = lin @ LUMA
    low = nd.gaussian_filter(L, 40)
    sharp = (nd.gaussian_laplace(L, 1.5) / np.maximum(low, 1e-4)) ** 2
    step = 32
    H, W = L.shape
    gy, gx = H // step, W // step
    s = sharp[: gy * step, : gx * step].reshape(gy, step, gx, step).mean((1, 3))
    lo = low[: gy * step, : gx * step].reshape(gy, step, gx, step).mean((1, 3))
    k = size // step
    ii = np.pad(s, ((1, 0), (1, 0))).cumsum(0).cumsum(1)
    win = ii[k:, k:] - ii[:-k, k:] - ii[k:, :-k] + ii[:-k, :-k]
    # penalise windows whose illumination varies a lot (vignette / shadow edges)
    lmin = nd.minimum_filter(lo, k)[k // 2: k // 2 + win.shape[0], k // 2: k // 2 + win.shape[1]]
    lmax = nd.maximum_filter(lo, k)[k // 2: k // 2 + win.shape[0], k // 2: k // 2 + win.shape[1]]
    score = win * np.clip(lmin / np.maximum(lmax, 1e-4), 0, 1) ** 0.5
    y, x = np.unravel_index(np.argmax(score), score.shape)
    return y * step, x * step


def seamless(field, tile, overlap):
    """field: (tile+overlap)^2 zero-mean detail -> tile^2 periodic, variance-preserving blend."""
    def blend_axis(a, axis):
        a = np.moveaxis(a, axis, 0)
        t = np.arange(overlap) / (overlap - 1)
        w = t * t * (3 - 2 * t)  # smoothstep 0->1
        w = w.reshape((-1,) + (1,) * (a.ndim - 1))
        out = a[:tile].copy()
        head, tail = a[:overlap], a[tile:tile + overlap]
        out[:overlap] = (w * head + (1 - w) * tail) / np.sqrt(w ** 2 + (1 - w) ** 2)
        return np.moveaxis(out, 0, axis)
    return blend_axis(blend_axis(field, 0), 1)


def light_azimuth(g):
    """Direction (radians, image coords, y down) along which shading energy is strongest."""
    n = g.shape[0]
    fx, fy = freq_grid(n)
    P = np.abs(np.fft.fft2(g)) ** 2
    r = np.hypot(fx, fy)
    m = (r > 0.01) & (r < 0.2)
    # second circular moment of the power spectrum -> principal axis
    th = np.arctan2(fy, fx)
    z = (P[m] * np.exp(2j * th[m])).sum() / P[m].sum()
    return 0.5 * np.angle(z), np.abs(z)


def grain_period(g):
    n = g.shape[0]
    fx, fy = freq_grid(n)
    r = np.hypot(fx, fy)
    P = np.abs(np.fft.fft2(g)) ** 2
    bins = np.linspace(0.005, 0.25, 120)
    idx = np.digitize(r.ravel(), bins)
    prof = np.bincount(idx, P.ravel(), len(bins) + 1)[1:-1] / np.maximum(np.bincount(idx, None, len(bins) + 1)[1:-1], 1)
    centers = 0.5 * (bins[1:] + bins[:-1])
    # spectral peak of r * P(r) (energy per log-frequency)
    k = np.argmax(prof * centers ** 2)
    return 1.0 / centers[k]


def light_side(lin, phi):
    """+1/-1: which end of the light axis the lamp is at, from where the whole photo is brightest."""
    L = np.asarray(Image.fromarray((lin @ LUMA).astype(np.float32)).resize((256, 256)))
    L = nd.gaussian_filter(L, 12)
    gy, gx = np.gradient(L)
    v = gx.mean() * np.cos(phi) + gy.mean() * np.sin(phi)
    return float(np.sign(v)), float(abs(v) / (np.hypot(gx.mean(), gy.mean()) + 1e-12))


def height_from_shading(g, phi, period, sfs_mix, reg, side_hint=0.0, denoise=1.0, iso=0.5):
    n = g.shape[0]
    fx, fy = freq_grid(n)
    lw = np.cos(phi) * fx + np.sin(phi) * fy  # l . omega
    r2 = fx ** 2 + fy ** 2
    G = np.fft.fft2(wrap_blur(g, denoise))  # sensor noise would otherwise become micro-bumps
    # shading ~ dh/dl  =>  G = 2*pi*i*(l.w) H ; regularised inverse
    Hs = G * np.conj(2j * np.pi * lw) / ((2 * np.pi) ** 2 * (lw ** 2 + reg * r2) + 1e-12)
    # drop scales much larger than the grain (surface is flat at large scale)
    f0 = 1.0 / (period * 4)
    hp = 1 - np.exp(-(r2 / f0 ** 2))
    Hs *= hp
    # isotropic cavity term: band-passed shading (dark crevices = low)
    Hc = np.fft.fft2(wrap_blur(g, max(denoise, 0.6)) - wrap_blur(g, period * 1.5))
    band = (r2 > (0.5 / (period * 4)) ** 2) & (r2 < 0.25 ** 2)
    Hs /= np.sqrt((np.abs(Hs[band]) ** 2).mean()) + 1e-12
    Hc /= np.sqrt((np.abs(Hc[band]) ** 2).mean()) + 1e-12

    def skew(x):
        x = x - x.mean()
        return float((x ** 3).mean() / (x.std() ** 3 + 1e-12))
    # the light axis is known but not which end the lamp is at
    if side_hint:  # from the photo's illumination falloff
        sign = -side_hint  # g = dh/dl  <=>  light arrives from -l
    else:  # embossed grain = plateaus with narrow grooves -> negative skew
        t = lambda sg: np.real(np.fft.ifft2(sfs_mix * sg * Hs + (1 - sfs_mix) * Hc))
        sign = 1.0 if skew(t(1.0)) <= skew(t(-1.0)) else -1.0
    Hs *= sign
    # shading only encodes slopes along the light, so trust SFS for frequencies along l and fall
    # back to the cavity term for frequencies across it (avoids streaks perpendicular to the light)
    cos2 = lw ** 2 / (r2 + 1e-12)
    w = sfs_mix * cos2
    H = w * Hs + (1 - w) * Hc
    # the photo under-represents detail across the light; leather grain is isotropic, so
    # equalise the angular power distribution (gain clipped so missing info isn't invented)
    th = np.arctan2(fy, fx) % np.pi
    nb = 36
    bi = np.minimum((th / np.pi * nb).astype(int), nb - 1)
    P = np.abs(H) ** 2
    ang = np.bincount(bi[band], P[band], nb) / np.maximum(np.bincount(bi[band], None, nb), 1)
    ang = nd.gaussian_filter1d(ang, 1.5, mode="wrap")
    gain = np.clip(np.sqrt(ang.mean() / np.maximum(ang, 1e-12)), 0.5, 2.0)
    H *= gain[bi] ** iso
    h = np.real(np.fft.ifft2(H))
    return h / (h.std() + 1e-9), sign, skew(h)


def normals_from_height(h, tilt_deg):
    """Scale slopes so the RMS surface tilt equals tilt_deg (resolution independent)."""
    dx = (np.roll(h, -1, 1) - np.roll(h, 1, 1)) * 0.5
    dy = (np.roll(h, -1, 0) - np.roll(h, 1, 0)) * 0.5
    strength = np.tan(np.radians(tilt_deg)) / (np.sqrt((dx ** 2 + dy ** 2).mean()) + 1e-12)
    nx, ny, nz = -dx * strength, dy * strength, np.ones_like(h)  # OpenGL: +Y up
    l = np.sqrt(nx ** 2 + ny ** 2 + nz ** 2)
    return np.stack([nx / l, ny / l, nz / l], -1)


def cavity_ao(h, period, amount):
    occ = np.zeros_like(h)
    for s, wgt in ((period * 0.25, 0.5), (period * 0.6, 0.35), (period * 1.5, 0.15)):
        occ += wgt * np.maximum(wrap_blur(h, s) - h, 0)
    occ /= occ.std() * 3 + 1e-9
    return np.clip(1 - amount * occ, 0, 1)


# ---------------------------------------------------------------- export
def save_png(path, a, bits=8):
    a = np.clip(a, 0, 1)
    if bits == 16:
        Image.fromarray((a * 65535 + 0.5).astype(np.uint16)).save(path)
    else:
        Image.fromarray((a * 255 + 0.5).astype(np.uint8)).save(path)


def write_glb(path, tex_files, size_m, repeats, name):
    """Square plane (size_m) with the material; textures embedded, UVs tiled `repeats` times."""
    s = size_m / 2
    pos = np.array([[-s, 0, s], [s, 0, s], [s, 0, -s], [-s, 0, -s]], np.float32)
    nrm = np.tile(np.array([0, 1, 0], np.float32), (4, 1))
    tan = np.tile(np.array([1, 0, 0, 1], np.float32), (4, 1))
    uv = np.array([[0, repeats], [repeats, repeats], [repeats, 0], [0, 0]], np.float32)
    idx = np.array([0, 1, 2, 0, 2, 3], np.uint16)
    blobs, views, acc = [], [], []

    def add(data, target=None):
        off = sum(len(b) for b in blobs)
        b = data.tobytes() if hasattr(data, "tobytes") else data
        pad = (-len(b)) % 4
        blobs.append(b + b"\0" * pad)
        v = {"buffer": 0, "byteOffset": off, "byteLength": len(b)}
        if target:
            v["target"] = target
        views.append(v)
        return len(views) - 1

    def accessor(data, ctype, typ, minmax=False):
        a = {"bufferView": add(data, 34963 if ctype == 5123 else 34962), "componentType": ctype,
             "count": len(data), "type": typ}
        if minmax:
            a["min"], a["max"] = data.min(0).tolist(), data.max(0).tolist()
        acc.append(a)
        return len(acc) - 1

    attrs = {"POSITION": accessor(pos, 5126, "VEC3", True), "NORMAL": accessor(nrm, 5126, "VEC3"),
             "TANGENT": accessor(tan, 5126, "VEC4"), "TEXCOORD_0": accessor(uv, 5126, "VEC2")}
    ind = accessor(idx, 5123, "SCALAR")
    images = []
    for key in ("basecolor", "orm", "normal_gl"):
        with open(tex_files[key], "rb") as f:
            images.append({"bufferView": add(f.read()), "mimeType": "image/png", "name": key})
    gltf = {
        "asset": {"version": "2.0", "generator": "flextex"},
        "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0, "name": name}],
        "meshes": [{"name": name, "primitives": [{"attributes": attrs, "indices": ind, "material": 0}]}],
        "materials": [{
            "name": name,
            "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 1.0,
                                     "roughnessFactor": 1.0, "metallicRoughnessTexture": {"index": 1}},
            "normalTexture": {"index": 2, "scale": 1.0},
            "occlusionTexture": {"index": 1, "strength": 1.0},
        }],
        "samplers": [{"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}],
        "images": images,
        "textures": [{"sampler": 0, "source": i} for i in range(3)],
        "accessors": acc, "bufferViews": views,
    }
    bin_ = b"".join(blobs)
    gltf["buffers"] = [{"byteLength": len(bin_)}]
    js = json.dumps(gltf, separators=(",", ":")).encode()
    js += b" " * ((-len(js)) % 4)
    with open(path, "wb") as f:
        f.write(struct.pack("<III", 0x46546C67, 2, 12 + 8 + len(js) + 8 + len(bin_)))
        f.write(struct.pack("<II", len(js), 0x4E4F534A) + js)
        f.write(struct.pack("<II", len(bin_), 0x004E4942) + bin_)


def write_u3ma(path, entries):
    """Zip subset required by U3MA: stored entries, UTF-8 flag, no extra fields/attributes, UTC times."""
    now = datetime.datetime.now(datetime.timezone.utc)
    dtime = (now.hour << 11) | (now.minute << 5) | (now.second // 2)
    ddate = ((now.year - 1980) << 9) | (now.month << 5) | now.day
    body, central = bytearray(), bytearray()
    for name, data in entries:
        fn = name.encode("utf-8")
        crc = zlib.crc32(data) & 0xFFFFFFFF
        off = len(body)
        body += struct.pack("<IHHHHHIIIHH", 0x04034B50, 0x14, 0x0800, 0, dtime, ddate, crc,
                            len(data), len(data), len(fn), 0) + fn + data
        central += struct.pack("<IHHHHHHIIIHHHHHII", 0x02014B50, 0x003F, 0x14, 0x0800, 0, dtime, ddate, crc,
                               len(data), len(data), len(fn), 0, 0, 0, 0, 0, off) + fn
    end = struct.pack("<IHHHHIIH", 0x06054B50, 0, 0, len(entries), len(entries), len(central), len(body), 0)
    with open(path, "wb") as f:
        f.write(bytes(body) + bytes(central) + end)


def write_u3m(out_dir, name, src_files, tile_mm, base_srgb, rough_mean, preview_rgb, version="1.1"):
    """Unified 3D Material (open spec, github.com/vizoogmbh/u3m) - KeyShot's Import Material dialog
    reads *.u3m. Writes a folder <name>_u3m[version]/ holding <name>.u3m + textures/ + preview.png,
    and (1.1 only) the same packed as a single <name>.u3ma for apps that take archives."""
    tag = "" if version == "1.1" else "_u3m" + version
    tex = {"basecolor": f"textures/{name}_basecolor.png", "normal": f"textures/{name}_normal.png",
           "roughness": f"textures/{name}_roughness.png"}
    src = {"basecolor": src_files["basecolor"], "normal": src_files["normal_gl"],  # U3M normals are OpenGL
           "roughness": src_files["roughness"]}
    res = Image.open(src["basecolor"]).size[0]
    if version == "1.1":  # lengths in mm, dpi per axis
        size, dpi = tile_mm, {"x": res / (tile_mm / 25.4), "y": res / (tile_mm / 25.4)}
        pv = Image.fromarray(preview_rgb)
        pdpi = pv.size[0] / (tile_mm / 25.4)
        preview = {"path": "preview.png", "width": tile_mm, "height": tile_mm, "dpi": {"x": pdpi, "y": pdpi}}
    else:  # 1.0: lengths in cm, single dpi
        size, dpi = tile_mm / 10.0, res / (tile_mm / 25.4)
        preview = None

    def image(key):
        return {"path": tex[key], "width": size, "height": size, "dpi": dpi,
                "repeat": {"mode": "normal", "rotation": 0}}

    def num(c):
        return {"constant": c, "texture": None}

    rgb = {"r": float(base_srgb[0]), "g": float(base_srgb[1]), "b": float(base_srgb[2])}
    front = {
        "shader": "principled",
        "alpha": num(1.0), "anisotropy_value": num(0.0), "anisotropy_rotation": num(0.0),
        "clearcoat_value": num(0.0), "clearcoat_roughness": num(0.0),
        "ior": num(1.5), "metalness": num(0.0), "displacement": num(0.0),
        "sheen_value": num(0.0), "sheen_tint": num(0.0), "specular_value": num(0.5), "specular_tint": num(0.0),
        "subsurface_radius": num(0.0), "subsurface_value": num(0.0), "transmission": num(0.0),
        "basecolor": {"constant": rgb, "texture": {"mode": "multiply", "factor": {"r": 1, "g": 1, "b": 1},
                                                   "image": image("basecolor")}},
        "subsurface_color": {"constant": {"r": 1, "g": 1, "b": 1}, "texture": None},
        "roughness": {"constant": float(rough_mean),
                      "texture": {"factor": 1.0, "offset": 0.0, "image": image("roughness")}},
    }
    stamp = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0).isoformat()
    mat = {"id": "{" + str(uuid.uuid4()) + "}", "name": name, "description": "Generated by flextex from a photo",
           "created": stamp, "modified": stamp, "front": front, "back": None}
    if version == "1.1":
        front["clearcoat_normal"] = {"constant": {"x": 0, "y": 0, "z": 1}, "texture": None}
        front["normal"] = {"constant": {"x": 0, "y": 0, "z": 1}, "texture": {"scale": 1.0, "image": image("normal")}}
        front["preview"] = preview
        mat.update({"side": None, "physics": None, "metadata": None})
    else:
        front["clearcoat_normal"] = num(0)
        front["normal"] = {"constant": 0, "texture": {"factor": 1, "offset": 0, "image": image("normal")}}
    doc = {"schema": version, "custom": None, "material": mat}

    entries = [(f"{name}.u3m", json.dumps(doc, indent=2).encode()), ("textures/", b"")]
    for k in ("basecolor", "normal", "roughness"):
        with open(src[k], "rb") as f:
            entries.append((tex[k], f.read()))
    if preview:
        buf = io.BytesIO(); Image.fromarray(preview_rgb).save(buf, "PNG")
        entries.append(("preview.png", buf.getvalue()))
    folder = os.path.join(out_dir, f"{name}_u3m{tag.replace('_u3m', '')}")
    shutil.rmtree(folder, ignore_errors=True)
    os.makedirs(folder)
    for rel, data in entries:
        dst = os.path.join(folder, rel)
        if rel.endswith("/"):
            os.makedirs(dst, exist_ok=True)
        else:
            with open(dst, "wb") as f:
                f.write(data)
    if version == "1.1":
        write_u3ma(os.path.join(out_dir, f"{name}.u3ma"), entries)
    return os.path.join(folder, f"{name}.u3m")


def preview_render(base_srgb8, normal, size=512):
    """Small top-down render under a raking light, for material browsers / thumbnails."""
    bc = srgb_to_lin(base_srgb8.astype(np.float32) / 255.0)
    L = np.array([0.55, 0.45, 0.7]); L /= np.linalg.norm(L)
    lit = bc * (0.25 + 0.9 * np.clip((normal * L).sum(-1), 0, 1))[..., None]
    img = (lin_to_srgb(lit) * 255 + 0.5).astype(np.uint8)
    return np.asarray(Image.fromarray(img).resize((size, size), Image.LANCZOS))


def write_mtlx(path, name, files):
    x = f"""<?xml version="1.0"?>
<materialx version="1.39" colorspace="lin_rec709">
  <nodegraph name="NG_{name}">
    <tiledimage name="base_color_tex" type="color3">
      <input name="file" type="filename" value="{files['basecolor']}" colorspace="srgb_texture" />
    </tiledimage>
    <tiledimage name="roughness_tex" type="float">
      <input name="file" type="filename" value="{files['roughness']}" />
    </tiledimage>
    <tiledimage name="normal_tex" type="vector3">
      <input name="file" type="filename" value="{files['normal_gl']}" />
    </tiledimage>
    <normalmap name="normal_map" type="vector3">
      <input name="in" type="vector3" nodename="normal_tex" />
    </normalmap>
    <output name="base_color_out" type="color3" nodename="base_color_tex" />
    <output name="roughness_out" type="float" nodename="roughness_tex" />
    <output name="normal_out" type="vector3" nodename="normal_map" />
  </nodegraph>
  <open_pbr_surface name="SR_{name}" type="surfaceshader">
    <input name="base_weight" type="float" value="1.0" />
    <input name="base_color" type="color3" nodegraph="NG_{name}" output="base_color_out" />
    <input name="base_metalness" type="float" value="0.0" />
    <input name="specular_weight" type="float" value="1.0" />
    <input name="specular_ior" type="float" value="1.5" />
    <input name="specular_roughness" type="float" nodegraph="NG_{name}" output="roughness_out" />
    <input name="geometry_normal" type="vector3" nodegraph="NG_{name}" output="normal_out" />
  </open_pbr_surface>
  <surfacematerial name="{name}" type="material">
    <input name="surfaceshader" type="surfaceshader" nodename="SR_{name}" />
  </surfacematerial>
</materialx>
"""
    with open(path, "w") as f:
        f.write(x)


# ---------------------------------------------------------------- main
def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("photo")
    ap.add_argument("-o", "--out", default="out")
    ap.add_argument("--name", default="material")
    ap.add_argument("--crop", type=int, default=1280, help="source crop size in px (before overlap)")
    ap.add_argument("--res", type=int, default=2048, help="output texture size")
    ap.add_argument("--overlap", type=float, default=0.18, help="seam blend width, fraction of crop")
    ap.add_argument("--sfs-mix", type=float, default=0.8, help="0 = cavity-only height, 1 = pure shape-from-shading")
    ap.add_argument("--sfs-reg", type=float, default=0.25, help="shape-from-shading regularisation (higher = fewer streaks)")
    ap.add_argument("--denoise", type=float, default=1.2, help="blur (px, source scale) before height recovery")
    ap.add_argument("--iso", type=float, default=0.5, help="0..1 how much to equalise detail across directions")
    ap.add_argument("--tilt", type=float, default=14.0, help="RMS surface tilt in degrees (normal map strength)")
    ap.add_argument("--albedo-detail", type=float, default=0.25, help="tonal variation in base color (tops lighter, crevices darker)")
    ap.add_argument("--rough", type=float, nargs=2, default=(0.52, 0.72), help="roughness on peaks / in crevices")
    ap.add_argument("--ao", type=float, default=0.6)
    ap.add_argument("--debug", action="store_true", help="write photo-vs-rerender comparison")
    ap.add_argument("--color", default="", help="true base colour as sRGB hex (overrides the photo's colour)")
    ap.add_argument("--tile-mm", type=float, default=0.0, help="real-world tile size (0 = estimate from grain)")
    ap.add_argument("--grain-mm", type=float, default=1.3, help="assumed grain feature size, used when --tile-mm=0")
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)

    lin = load_linear(a.photo)
    ov = int(a.crop * a.overlap)
    full = a.crop + ov
    y0, x0 = choose_crop(lin, full)
    src = lin[y0:y0 + full, x0:x0 + full]

    # --- delight: illumination = heavy blur; detail = log ratio
    L = np.maximum(src @ LUMA, 1e-5)
    illum = nd.gaussian_filter(L, full / 10, mode="reflect")
    g = np.log(L / illum)
    g -= nd.gaussian_filter(g, full / 10, mode="reflect")
    chroma = src / L[..., None]
    chroma = nd.gaussian_filter(chroma, (full / 20, full / 20, 0), mode="reflect")
    if a.color:  # photo white balance / exposure can't be trusted -> use the known colour
        hx = a.color.lstrip("#")
        base_rgb = srgb_to_lin(np.array([int(hx[i:i + 2], 16) for i in (0, 2, 4)]) / 255.0)
    else:
        base_rgb = chroma.reshape(-1, 3).mean(0) * float(np.mean(lin @ LUMA))  # photo's average colour

    g = seamless(g, a.crop, ov)
    g -= g.mean()
    period = grain_period(g)
    phi, aniso = light_azimuth(g)
    side, side_conf = light_side(lin, phi)
    h, sign, agree = height_from_shading(g, phi, period, a.sfs_mix, reg=a.sfs_reg,
                                         side_hint=side if side_conf > 0.3 else 0.0, denoise=a.denoise, iso=a.iso)

    if a.debug:  # photo shading vs. re-render of the recovered surface under the estimated light
        nn = normals_from_height(h, a.tilt)
        lx, ly = sign * np.cos(phi), sign * np.sin(phi)
        ld = np.array([-lx, ly, 1.0]); ld /= np.linalg.norm(ld)  # light from -l; normal-map y is up
        ren = (nn * ld).sum(-1)
        c = slice(ov + 40, ov + 40 + 512)
        A, B = g[c, c], ren[c, c]
        A = (A - A.mean()) / A.std(); B = (B - B.mean()) / B.std()
        print("re-render vs photo correlation:", round(float((A * B).mean()), 3))
        save_png(os.path.join(a.out, f"{a.name}_debug_compare.png"),
                 np.clip(0.5 + np.concatenate([A, np.ones((512, 8)) * 4, B], 1) / 5, 0, 1))

    # --- upsample periodic fields to output resolution
    scale = a.res / a.crop
    h = fft_resize(h, a.res)
    period_out = period * scale

    n = normals_from_height(h, a.tilt)
    ao = cavity_ao(h, period_out, a.ao)
    hn = np.clip(0.5 + h / 6.0, 0, 1)  # +-3 sigma -> 0..1

    # base colour: flat colour, slightly lighter on grain tops and darker in crevices. Driven by the
    # recovered height, not the photo's shading, so the photo's light direction isn't baked in.
    shade = np.exp(a.albedo_detail * 0.5 * np.clip(h, -3, 3))
    base = base_rgb[None, None, :] * shade[..., None] * (0.85 + 0.15 * ao[..., None])
    base *= np.mean(base_rgb) / np.mean(base)  # keep the average colour faithful to the photo

    rough = a.rough[1] + (a.rough[0] - a.rough[1]) * np.clip(hn * 1.6 - 0.3, 0, 1)
    rough = wrap_blur(rough, 0.8 * scale)

    files = {"basecolor": f"{a.name}_basecolor.png", "normal_gl": f"{a.name}_normal_gl.png",
             "normal_dx": f"{a.name}_normal_dx.png", "roughness": f"{a.name}_roughness.png",
             "metallic": f"{a.name}_metallic.png", "ao": f"{a.name}_ao.png",
             "height": f"{a.name}_height.png", "orm": f"{a.name}_orm.png"}
    P = lambda k: os.path.join(a.out, files[k])
    save_png(P("basecolor"), lin_to_srgb(base))
    save_png(P("normal_gl"), n * 0.5 + 0.5)
    ndx = n.copy(); ndx[..., 1] *= -1
    save_png(P("normal_dx"), ndx * 0.5 + 0.5)
    save_png(P("roughness"), rough)
    save_png(P("metallic"), np.zeros_like(rough))
    save_png(P("ao"), ao)
    save_png(P("height"), hn, bits=16)
    save_png(P("orm"), np.stack([ao, rough, np.zeros_like(rough)], -1))

    tile_mm = a.tile_mm or (a.res / period_out) * a.grain_mm
    write_glb(os.path.join(a.out, f"{a.name}.glb"), {k: P(k) for k in files}, 0.3, 300 / tile_mm, a.name)
    write_mtlx(os.path.join(a.out, f"{a.name}.mtlx"), a.name, files)
    base8 = np.asarray(Image.open(P("basecolor")))
    pv = preview_render(base8, n)
    base_avg = base8.reshape(-1, 3).mean(0) / 255.0
    for ver in ("1.1", "1.0"):
        write_u3m(a.out, a.name, {k: P(k) for k in files}, tile_mm, base_avg, float(rough.mean()), pv, ver)

    info = {"crop_xy": [int(x0), int(y0)], "crop_px": full, "grain_period_src_px": round(period, 2),
            "light_azimuth_deg": round(float(np.degrees(phi)), 1), "shading_anisotropy": round(float(aniso), 3),
            "light_sign": sign, "height_skew": round(agree, 3), "base_color_linear": [round(float(c), 4) for c in base_rgb],
            "base_color_srgb8": [int(round(c * 255)) for c in lin_to_srgb(base_rgb)],
            "tile_size_mm": round(tile_mm, 1), "files": files}
    with open(os.path.join(a.out, f"{a.name}_info.json"), "w") as f:
        json.dump(info, f, indent=2)
    print(json.dumps(info, indent=2))


if __name__ == "__main__":
    main()
