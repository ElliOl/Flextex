//! Writers: PNG texture set, U3M 1.1 / 1.0 (+ .u3ma), glTF binary, MaterialX (OpenPBR), settings JSON.

use crate::material::Props;
use crate::pipeline::{lin_to_srgb, srgb_to_lin, Maps};
use anyhow::Result;
use image::{GrayImage, ImageBuffer, Luma, RgbImage};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

pub struct Options {
    pub name: String,
    pub png: bool,
    pub u3m: bool,
    pub glb: bool,
    pub mtlx: bool,
    pub u3m_displacement: bool,
}

pub struct Textures {
    pub basecolor: RgbImage,
    pub normal_gl: RgbImage,
    pub normal_dx: RgbImage,
    pub roughness: GrayImage,
    pub metallic: GrayImage,
    pub ao: GrayImage,
    pub height: ImageBuffer<Luma<u16>, Vec<u16>>,
    pub orm: RgbImage,
}

fn u8c(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

pub fn textures(m: &Maps, props: &Props) -> Textures {
    let n = m.n as u32;
    let rgb = |f: &(dyn Fn(usize) -> [u8; 3] + Sync)| {
        let buf: Vec<u8> = (0..m.n * m.n).into_par_iter().flat_map_iter(|i| f(i)).collect();
        RgbImage::from_raw(n, n, buf).unwrap()
    };
    let gray = |f: &(dyn Fn(usize) -> u8 + Sync)| {
        let buf: Vec<u8> = (0..m.n * m.n).into_par_iter().map(|i| f(i)).collect();
        GrayImage::from_raw(n, n, buf).unwrap()
    };
    let metal = u8c(props.metalness);
    Textures {
        basecolor: rgb(&|i| m.base[i].map(|c| u8c(lin_to_srgb(c)))),
        normal_gl: rgb(&|i| m.normal[i].map(|c| u8c(c * 0.5 + 0.5))),
        normal_dx: rgb(&|i| {
            let v = m.normal[i];
            [u8c(v[0] * 0.5 + 0.5), u8c(-v[1] * 0.5 + 0.5), u8c(v[2] * 0.5 + 0.5)]
        }),
        roughness: gray(&|i| u8c(m.rough[i])),
        metallic: gray(&|_| metal),
        ao: gray(&|i| u8c(m.ao[i])),
        height: ImageBuffer::from_raw(n, n, m.height.par_iter().map(|&v| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16).collect()).unwrap(),
        orm: rgb(&|i| [u8c(m.ao[i]), u8c(m.rough[i]), metal]),
    }
}

fn encode_rgb(img: &RgbImage) -> Vec<u8> {
    let mut c = Cursor::new(Vec::new());
    img.write_to(&mut c, image::ImageFormat::Png).unwrap();
    c.into_inner()
}
fn encode_gray(img: &GrayImage) -> Vec<u8> {
    let mut c = Cursor::new(Vec::new());
    img.write_to(&mut c, image::ImageFormat::Png).unwrap();
    c.into_inner()
}
fn encode_gray16(img: &ImageBuffer<Luma<u16>, Vec<u16>>) -> Vec<u8> {
    let mut c = Cursor::new(Vec::new());
    img.write_to(&mut c, image::ImageFormat::Png).unwrap();
    c.into_inner()
}

/// Everything encoded once, reused by every container format.
struct Encoded {
    basecolor: Vec<u8>,
    normal_gl: Vec<u8>,
    normal_dx: Vec<u8>,
    roughness: Vec<u8>,
    metallic: Vec<u8>,
    ao: Vec<u8>,
    height: Vec<u8>,
    orm: Vec<u8>,
    coat_normal: Option<Vec<u8>>, // U3M only, while the coat follows the relief
    coat_roughness: Option<Vec<u8>>, // while the coat is rougher on its peaks or in its crevices
}

/// The coat follows the relief by this much (0 = a smooth coat, or no coat at all).
fn coat_follow(props: &Props) -> f32 {
    if props.coat_weight > 0.0 { props.coat_texture } else { 0.0 }
}

/// Normal map for a coat that follows the relief by `s`: the base normal's tilt scaled by `s` and
/// renormalized, the way glTF's normal scale works (U3M has no strength for its normal maps).
fn coat_normal_gl(m: &Maps, s: f32) -> RgbImage {
    let n = m.n as u32;
    let buf: Vec<u8> = m.normal.par_iter().flat_map_iter(|v| {
        let (x, y, z) = (v[0] * s, v[1] * s, v[2]);
        let l = (x * x + y * y + z * z).sqrt().max(1e-6);
        [x, y, z].map(|c| u8c(c / l * 0.5 + 0.5))
    }).collect();
    RgbImage::from_raw(n, n, buf).unwrap()
}

/// The coat's roughness per pixel, for a coat rougher on its peaks or in its crevices.
fn coat_roughness(m: &Maps, props: &Props) -> GrayImage {
    let n = m.n as u32;
    GrayImage::from_raw(n, n, m.peak.par_iter().map(|&w| u8c(props.coat_rough_at(w))).collect()).unwrap()
}

pub fn export_all(
    dir: &Path, opt: &Options, maps: &Maps, props: &Props, preview_rgb: &RgbImage, settings: Value,
) -> Result<Vec<PathBuf>> {
    let out = dir.join(&opt.name);
    fs::create_dir_all(&out)?;
    let t = textures(maps, props);
    let parts: Vec<Vec<u8>> = [0usize, 1, 2, 3, 4, 5, 6, 7].par_iter().map(|&k| match k {
        0 => encode_rgb(&t.basecolor),
        1 => encode_rgb(&t.normal_gl),
        2 => encode_rgb(&t.normal_dx),
        3 => encode_gray(&t.roughness),
        4 => encode_gray(&t.metallic),
        5 => encode_gray(&t.ao),
        6 => encode_gray16(&t.height),
        _ => encode_rgb(&t.orm),
    }).collect();
    let mut it = parts.into_iter();
    let e = Encoded {
        basecolor: it.next().unwrap(), normal_gl: it.next().unwrap(), normal_dx: it.next().unwrap(),
        roughness: it.next().unwrap(), metallic: it.next().unwrap(), ao: it.next().unwrap(),
        height: it.next().unwrap(), orm: it.next().unwrap(),
        coat_normal: (opt.u3m && coat_follow(props) > 0.0).then(|| encode_rgb(&coat_normal_gl(maps, coat_follow(props)))),
        coat_roughness: (props.coat_spread() != 0.0).then(|| encode_gray(&coat_roughness(maps, props))),
    };
    let name = &opt.name;
    let mut written = vec![];
    let tex_name = |k: &str| format!("{name}_{k}.png");
    if opt.png || opt.mtlx {
        for (k, b) in [("basecolor", &e.basecolor), ("normal_gl", &e.normal_gl), ("normal_dx", &e.normal_dx),
            ("roughness", &e.roughness), ("metallic", &e.metallic), ("ao", &e.ao), ("height", &e.height), ("orm", &e.orm)] {
            let p = out.join(tex_name(k));
            fs::write(&p, b)?;
            written.push(p);
        }
        if let Some(b) = &e.coat_roughness {
            let p = out.join(tex_name("coat_roughness"));
            fs::write(&p, b)?;
            written.push(p);
        }
    }
    let base_avg = avg_srgb(&t.basecolor);
    if opt.u3m {
        written.extend(write_u3m(&out, name, &e, maps, props, base_avg, preview_rgb, "1.1", opt.u3m_displacement)?);
        written.extend(write_u3m(&out, name, &e, maps, props, base_avg, preview_rgb, "1.0", opt.u3m_displacement)?);
    }
    if opt.glb {
        let p = out.join(format!("{name}.glb"));
        write_glb(&p, name, &e, maps, props)?;
        written.push(p);
    }
    if opt.mtlx {
        let p = out.join(format!("{name}.mtlx"));
        fs::write(&p, mtlx(name, maps, props))?;
        written.push(p);
    }
    let p = out.join(format!("{name}_settings.json"));
    fs::write(&p, serde_json::to_string_pretty(&settings)?)?;
    written.push(p);
    let p = out.join("preview.png");
    preview_rgb.save(&p)?;
    written.push(p);
    Ok(written)
}

fn avg_srgb(img: &RgbImage) -> [f32; 3] {
    let mut s = [0f64; 3];
    for p in img.pixels() {
        for c in 0..3 {
            s[c] += p[c] as f64;
        }
    }
    let n = (img.width() * img.height()) as f64 * 255.0;
    [(s[0] / n) as f32, (s[1] / n) as f32, (s[2] / n) as f32]
}

fn f0_from(props: &Props) -> f32 {
    let r = (props.ior - 1.0) / (props.ior + 1.0);
    r * r * props.specular_weight
}

// ------------------------------------------------------------------ U3M

#[allow(clippy::too_many_arguments)]
fn write_u3m(
    out: &Path, name: &str, e: &Encoded, maps: &Maps, props: &Props, base_avg: [f32; 3], preview: &RgbImage,
    version: &str, displacement: bool,
) -> Result<Vec<PathBuf>> {
    let v11 = version == "1.1";
    let res = maps.n as f64;
    let tile = maps.tile_mm as f64;
    let (size, dpi): (f64, Value) = if v11 {
        (tile, json!({"x": res / (tile / 25.4), "y": res / (tile / 25.4)}))
    } else {
        (tile / 10.0, json!(res / (tile / 25.4))) // 1.0: centimetres, single dpi
    };
    let tex = |k: &str| format!("textures/{name}_{k}.png");
    let image = |k: &str| json!({"path": tex(k), "width": size, "height": size, "dpi": dpi,
                                 "repeat": {"mode": "normal", "rotation": 0}});
    let num = |c: f32| json!({"constant": c, "texture": null});
    let scalar_tex = |c: f32, k: &str, factor: f32| {
        if v11 {
            json!({"constant": c, "texture": {"factor": factor, "offset": 0.0, "image": image(k)}})
        } else {
            json!({"constant": c, "texture": {"factor": factor, "offset": 0, "image": image(k)}})
        }
    };
    let rgb = json!({"r": base_avg[0], "g": base_avg[1], "b": base_avg[2]});
    let color_tex = |k: &str| json!({"constant": rgb, "texture": {"mode": "multiply", "factor": {"r": 1, "g": 1, "b": 1}, "image": image(k)}});
    let rough_mean = maps.rough.iter().sum::<f32>() / maps.rough.len() as f32;
    let mut front = json!({
        "shader": "principled",
        "alpha": num(1.0),
        "anisotropy_value": num(0.0),
        "anisotropy_rotation": num(0.0),
        "clearcoat_value": num(props.coat_weight),
        "clearcoat_roughness": if e.coat_roughness.is_some() {
            scalar_tex(props.coat_roughness, "coat_roughness", 1.0)
        } else {
            num(props.coat_roughness)
        },
        "ior": num(props.ior),
        "metalness": num(props.metalness),
        "displacement": if displacement { scalar_tex(0.5, "height", 1.0) } else { num(0.0) },
        "sheen_value": num(props.sheen_weight),
        "sheen_tint": num(0.5),
        "specular_value": num((f0_from(props) / 0.08).clamp(0.0, 1.0)),
        "specular_tint": num(0.0),
        "subsurface_radius": num(props.subsurface_radius_mm),
        "subsurface_value": num(props.subsurface_weight),
        "transmission": num(props.transmission_weight),
        "basecolor": color_tex("basecolor"),
        "subsurface_color": color_tex("basecolor"),
        "roughness": scalar_tex(rough_mean, "roughness", 1.0),
    });
    let stamp = chrono_like_now();
    let mut mat = json!({
        "id": format!("{{{}}}", uuid::Uuid::new_v4()),
        "name": name,
        "description": "Generated by Flextex from a photo",
        "created": stamp, "modified": stamp,
        "back": null,
    });
    // a coat that follows the relief gets its own normal map, baked at its strength
    let coat_n = e.coat_normal.is_some();
    if v11 {
        front["clearcoat_normal"] = if coat_n {
            json!({"constant": {"x": 0, "y": 0, "z": 1}, "texture": {"scale": 1.0, "image": image("coat_normal")}})
        } else {
            json!({"constant": {"x": 0, "y": 0, "z": 1}, "texture": null})
        };
        front["normal"] = json!({"constant": {"x": 0, "y": 0, "z": 1}, "texture": {"scale": 1.0, "image": image("normal")}});
        let pdpi = preview.width() as f64 / (tile / 25.4);
        front["preview"] = json!({"path": "preview.png", "width": tile, "height": tile, "dpi": {"x": pdpi, "y": pdpi}});
        mat["side"] = Value::Null;
        mat["physics"] = Value::Null;
        mat["metadata"] = Value::Null;
    } else {
        front["clearcoat_normal"] = if coat_n {
            json!({"constant": 0, "texture": {"factor": 1, "offset": 0, "image": image("coat_normal")}})
        } else {
            num(0.0)
        };
        front["normal"] = json!({"constant": 0, "texture": {"factor": 1, "offset": 0, "image": image("normal")}});
    }
    mat["front"] = front;
    let doc = json!({"schema": version, "custom": null, "material": mat});

    let mut entries: Vec<(String, Vec<u8>)> = vec![
        (format!("{name}.u3m"), serde_json::to_vec_pretty(&doc)?),
        ("textures/".into(), vec![]),
        (tex("basecolor"), e.basecolor.clone()),
        (tex("normal"), e.normal_gl.clone()), // U3M normals are OpenGL convention
        (tex("roughness"), e.roughness.clone()),
    ];
    if let Some(c) = &e.coat_normal {
        entries.push((tex("coat_normal"), c.clone()));
    }
    if let Some(c) = &e.coat_roughness {
        entries.push((tex("coat_roughness"), c.clone()));
    }
    if displacement {
        entries.push((tex("height"), e.height.clone()));
    }
    if v11 {
        entries.push(("preview.png".into(), encode_rgb(preview)));
    }
    let folder = out.join(if v11 { format!("{name}_u3m") } else { format!("{name}_u3m1.0") });
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder)?;
    for (rel, data) in &entries {
        let p = folder.join(rel);
        if rel.ends_with('/') {
            fs::create_dir_all(&p)?;
        } else {
            fs::write(&p, data)?;
        }
    }
    let mut written = vec![folder.join(format!("{name}.u3m"))];
    if v11 {
        let p = out.join(format!("{name}.u3ma"));
        write_u3ma(&p, &entries)?;
        written.push(p);
    }
    Ok(written)
}

fn chrono_like_now() -> String {
    // RFC3339 UTC without pulling in chrono
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+00:00", rem / 3600, (rem / 60) % 60, rem % 60)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Zip subset required by U3MA: stored entries, UTF-8 flag, no extra fields/attributes, UTC times.
fn write_u3ma(path: &Path, entries: &[(String, Vec<u8>)]) -> Result<()> {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let (y, mo, d) = civil_from_days(days);
    let dtime = (((rem / 3600) as u16) << 11) | ((((rem / 60) % 60) as u16) << 5) | (((rem % 60) / 2) as u16);
    let ddate = (((y - 1980) as u16) << 9) | ((mo as u16) << 5) | d as u16;
    let mut body: Vec<u8> = vec![];
    let mut central: Vec<u8> = vec![];
    let le16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());
    let le32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_le_bytes());
    for (name, data) in entries {
        let fname = name.as_bytes();
        let crc = crc32fast::hash(data);
        let off = body.len() as u32;
        le32(&mut body, 0x04034B50);
        le16(&mut body, 0x14);
        le16(&mut body, 0x0800);
        le16(&mut body, 0);
        le16(&mut body, dtime);
        le16(&mut body, ddate);
        le32(&mut body, crc);
        le32(&mut body, data.len() as u32);
        le32(&mut body, data.len() as u32);
        le16(&mut body, fname.len() as u16);
        le16(&mut body, 0);
        body.extend_from_slice(fname);
        body.extend_from_slice(data);

        le32(&mut central, 0x02014B50);
        le16(&mut central, 0x003F);
        le16(&mut central, 0x14);
        le16(&mut central, 0x0800);
        le16(&mut central, 0);
        le16(&mut central, dtime);
        le16(&mut central, ddate);
        le32(&mut central, crc);
        le32(&mut central, data.len() as u32);
        le32(&mut central, data.len() as u32);
        le16(&mut central, fname.len() as u16);
        for _ in 0..4 {
            le16(&mut central, 0); // extra, comment, disk start, internal attrs
        }
        le32(&mut central, 0); // external attrs
        le32(&mut central, off);
        central.extend_from_slice(fname);
    }
    let mut end = vec![];
    le32(&mut end, 0x06054B50);
    le16(&mut end, 0);
    le16(&mut end, 0);
    le16(&mut end, entries.len() as u16);
    le16(&mut end, entries.len() as u16);
    le32(&mut end, central.len() as u32);
    le32(&mut end, body.len() as u32);
    le16(&mut end, 0);
    let mut all = body;
    all.extend(central);
    all.extend(end);
    fs::write(path, all)?;
    Ok(())
}

// ------------------------------------------------------------------ glTF

fn write_glb(path: &Path, name: &str, e: &Encoded, maps: &Maps, props: &Props) -> Result<()> {
    // 30 cm plane, UVs repeat at the real tile size
    let s = 0.15f32;
    let rep = 300.0 / maps.tile_mm;
    let pos: [f32; 12] = [-s, 0., s, s, 0., s, s, 0., -s, -s, 0., -s];
    let nrm: [f32; 12] = [0., 1., 0., 0., 1., 0., 0., 1., 0., 0., 1., 0.];
    let tan: [f32; 16] = [1., 0., 0., 1., 1., 0., 0., 1., 1., 0., 0., 1., 1., 0., 0., 1.];
    let uv: [f32; 8] = [0., rep, rep, rep, rep, 0., 0., 0.];
    let idx: [u16; 6] = [0, 1, 2, 0, 2, 3];
    let mut bin: Vec<u8> = vec![];
    let mut views: Vec<Value> = vec![];
    let mut add = |data: &[u8], target: Option<u32>, bin: &mut Vec<u8>| -> usize {
        let off = bin.len();
        bin.extend_from_slice(data);
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let mut v = json!({"buffer": 0, "byteOffset": off, "byteLength": data.len()});
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        views.push(v);
        views.len() - 1
    };
    let f32b = |a: &[f32]| a.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let vp = add(&f32b(&pos), Some(34962), &mut bin);
    let vn = add(&f32b(&nrm), Some(34962), &mut bin);
    let vt = add(&f32b(&tan), Some(34962), &mut bin);
    let vu = add(&f32b(&uv), Some(34962), &mut bin);
    let vi = add(&idx.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(), Some(34963), &mut bin);
    let ib = add(&e.basecolor, None, &mut bin);
    let io = add(&e.orm, None, &mut bin);
    let inn = add(&e.normal_gl, None, &mut bin);
    let icr = e.coat_roughness.as_ref().map(|b| add(b, None, &mut bin));

    let emissive = props.emission_strength > 0.0;
    let ec = props.emission_color.map(|c| srgb_to_lin(c as f32 / 255.0));
    let mut mat = json!({
        "name": name,
        "pbrMetallicRoughness": {
            "baseColorTexture": {"index": 0}, "metallicFactor": 1.0, "roughnessFactor": 1.0,
            "metallicRoughnessTexture": {"index": 1}
        },
        "normalTexture": {"index": 2, "scale": 1.0},
        "occlusionTexture": {"index": 1, "strength": 1.0},
        "extensions": {
            "KHR_materials_ior": {"ior": props.ior},
            "KHR_materials_specular": {"specularFactor": props.specular_weight},
        }
    });
    let mut used = vec!["KHR_materials_ior", "KHR_materials_specular"];
    let ext = mat["extensions"].as_object_mut().unwrap();
    if props.coat_weight > 0.0 {
        let mut coat = json!({"clearcoatFactor": props.coat_weight, "clearcoatRoughnessFactor": props.coat_roughness});
        if props.coat_texture > 0.0 {
            // the coat follows the relief: the base's normal map, its tilt scaled down
            coat["clearcoatNormalTexture"] = json!({"index": 2, "scale": props.coat_texture});
        }
        if icr.is_some() {
            // rougher on the peaks or in the crevices: the roughness is baked into the map (read from G)
            coat["clearcoatRoughnessFactor"] = json!(1.0);
            coat["clearcoatRoughnessTexture"] = json!({"index": 3});
        }
        ext.insert("KHR_materials_clearcoat".into(), coat);
        used.push("KHR_materials_clearcoat");
    }
    if props.transmission_weight > 0.0 {
        ext.insert("KHR_materials_transmission".into(), json!({"transmissionFactor": props.transmission_weight}));
        ext.insert("KHR_materials_volume".into(), json!({"thicknessFactor": 0.002, "attenuationDistance": 0.01,
            "attenuationColor": maps.base_color_lin}));
        used.extend(["KHR_materials_transmission", "KHR_materials_volume"]);
    }
    if props.subsurface_weight > 0.0 {
        ext.insert("KHR_materials_diffuse_transmission".into(), json!({"diffuseTransmissionFactor": props.subsurface_weight,
            "diffuseTransmissionColorFactor": maps.base_color_lin}));
        used.push("KHR_materials_diffuse_transmission");
    }
    if props.sheen_weight > 0.0 {
        let c = maps.base_color_lin.map(|v| (v * 0.5 + 0.5 * props.sheen_weight).min(1.0));
        ext.insert("KHR_materials_sheen".into(), json!({"sheenColorFactor": c, "sheenRoughnessFactor": props.sheen_roughness}));
        used.push("KHR_materials_sheen");
    }
    if emissive {
        mat["emissiveFactor"] = json!(ec);
        if props.emission_textured {
            mat["emissiveTexture"] = json!({"index": 0});
        }
        mat["extensions"]["KHR_materials_emissive_strength"] = json!({"emissiveStrength": props.emission_strength});
        used.push("KHR_materials_emissive_strength");
    }
    let mut images = vec![
        json!({"bufferView": ib, "mimeType": "image/png", "name": "basecolor"}),
        json!({"bufferView": io, "mimeType": "image/png", "name": "orm"}),
        json!({"bufferView": inn, "mimeType": "image/png", "name": "normal"}),
    ];
    if let Some(v) = icr {
        images.push(json!({"bufferView": v, "mimeType": "image/png", "name": "coat_roughness"}));
    }
    let texs: Vec<Value> = (0..images.len()).map(|i| json!({"sampler": 0, "source": i})).collect();
    let gltf = json!({
        "asset": {"version": "2.0", "generator": "Flextex"},
        "extensionsUsed": used,
        "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0, "name": name}],
        "meshes": [{"name": name, "primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1, "TANGENT": 2, "TEXCOORD_0": 3}, "indices": 4, "material": 0}]}],
        "materials": [mat],
        "samplers": [{"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}],
        "images": images,
        "textures": texs,
        "accessors": [
            {"bufferView": vp, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-s, 0, -s], "max": [s, 0, s]},
            {"bufferView": vn, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": vt, "componentType": 5126, "count": 4, "type": "VEC4"},
            {"bufferView": vu, "componentType": 5126, "count": 4, "type": "VEC2"},
            {"bufferView": vi, "componentType": 5123, "count": 6, "type": "SCALAR"}
        ],
        "bufferViews": views,
        "buffers": [{"byteLength": bin.len()}],
    });
    let mut js = serde_json::to_vec(&gltf)?;
    while js.len() % 4 != 0 {
        js.push(b' ');
    }
    let mut out = vec![];
    out.extend_from_slice(&0x46546C67u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&((12 + 8 + js.len() + 8 + bin.len()) as u32).to_le_bytes());
    out.extend_from_slice(&(js.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
    out.extend_from_slice(&js);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E4942u32.to_le_bytes());
    out.extend_from_slice(&bin);
    fs::write(path, out)?;
    Ok(())
}

// ------------------------------------------------------------------ MaterialX / OpenPBR

fn mtlx(name: &str, maps: &Maps, p: &Props) -> String {
    let f = |k: &str| format!("{name}_{k}.png");
    let ec = p.emission_color.map(|c| srgb_to_lin(c as f32 / 255.0));
    let uv = 1.0; // one texture tile per UV unit
    let emission = if p.emission_strength > 0.0 {
        let src = if p.emission_textured {
            r#"<input name="emission_color" type="color3" nodegraph="NG" output="base_color_out" />"#.to_string()
        } else {
            format!(r#"<input name="emission_color" type="color3" value="{:.4}, {:.4}, {:.4}" />"#, ec[0], ec[1], ec[2])
        };
        format!("    <input name=\"emission_luminance\" type=\"float\" value=\"{:.1}\" />\n    {src}\n", p.emission_strength * 500.0)
    } else {
        String::new()
    };
    // a coat that follows the relief: the same normal texture through its own, weaker normal map
    let ct = coat_follow(p);
    let (coat_node, coat_out, coat_normal) = if ct > 0.0 {
        (format!(r#"    <normalmap name="coat_normal_map" type="vector3">
      <input name="in" type="vector3" nodename="normal_tex" />
      <input name="scale" type="float" value="{ct}" />
    </normalmap>
"#),
         r#"    <output name="coat_normal_out" type="vector3" nodename="coat_normal_map" />
"#.to_string(),
         r#"    <input name="geometry_coat_normal" type="vector3" nodegraph="NG" output="coat_normal_out" />
"#.to_string())
    } else {
        (String::new(), String::new(), String::new())
    };
    // a coat rougher on its peaks or in its crevices: its own roughness texture
    let (coatr_node, coatr_out, coatr) = if p.coat_spread() != 0.0 {
        (format!(r#"    <tiledimage name="coat_roughness_tex" type="float">
      <input name="file" type="filename" value="{}" />
      <input name="uvtiling" type="vector2" value="{uv}, {uv}" />
    </tiledimage>
"#, f("coat_roughness")),
         r#"    <output name="coat_roughness_out" type="float" nodename="coat_roughness_tex" />
"#.to_string(),
         r#"nodegraph="NG" output="coat_roughness_out""#.to_string())
    } else {
        (String::new(), String::new(), format!(r#"value="{}""#, p.coat_roughness))
    };
    format!(r#"<?xml version="1.0"?>
<!-- Flextex: one texture tile = {tile:.1} mm. Scale UVs so 1 unit = {tile:.1} mm. -->
<materialx version="1.39" colorspace="lin_rec709">
  <nodegraph name="NG">
    <tiledimage name="base_color_tex" type="color3">
      <input name="file" type="filename" value="{bc}" colorspace="srgb_texture" />
      <input name="uvtiling" type="vector2" value="{uv}, {uv}" />
    </tiledimage>
    <tiledimage name="roughness_tex" type="float">
      <input name="file" type="filename" value="{ro}" />
      <input name="uvtiling" type="vector2" value="{uv}, {uv}" />
    </tiledimage>
    <tiledimage name="normal_tex" type="vector3">
      <input name="file" type="filename" value="{nm}" />
      <input name="uvtiling" type="vector2" value="{uv}, {uv}" />
    </tiledimage>
    <normalmap name="normal_map" type="vector3">
      <input name="in" type="vector3" nodename="normal_tex" />
    </normalmap>
{coat_node}{coatr_node}    <output name="base_color_out" type="color3" nodename="base_color_tex" />
    <output name="roughness_out" type="float" nodename="roughness_tex" />
    <output name="normal_out" type="vector3" nodename="normal_map" />
{coat_out}{coatr_out}  </nodegraph>
  <open_pbr_surface name="SR_{name}" type="surfaceshader">
    <input name="base_weight" type="float" value="1.0" />
    <input name="base_color" type="color3" nodegraph="NG" output="base_color_out" />
    <input name="base_metalness" type="float" value="{metal}" />
    <input name="specular_weight" type="float" value="{spec}" />
    <input name="specular_ior" type="float" value="{ior}" />
    <input name="specular_roughness" type="float" nodegraph="NG" output="roughness_out" />
    <input name="coat_weight" type="float" value="{coat}" />
    <input name="coat_roughness" type="float" {coatr} />
    <input name="transmission_weight" type="float" value="{trans}" />
    <input name="transmission_color" type="color3" nodegraph="NG" output="base_color_out" />
    <input name="subsurface_weight" type="float" value="{sss}" />
    <input name="subsurface_color" type="color3" nodegraph="NG" output="base_color_out" />
    <input name="subsurface_radius" type="float" value="{sssr}" />
    <input name="fuzz_weight" type="float" value="{fuzz}" />
    <input name="fuzz_roughness" type="float" value="{fuzzr}" />
{emission}    <input name="geometry_normal" type="vector3" nodegraph="NG" output="normal_out" />
{coat_normal}  </open_pbr_surface>
  <surfacematerial name="{name}" type="material">
    <input name="surfaceshader" type="surfaceshader" nodename="SR_{name}" />
  </surfacematerial>
</materialx>
"#,
        tile = maps.tile_mm, bc = f("basecolor"), ro = f("roughness"), nm = f("normal_gl"),
        metal = p.metalness, spec = p.specular_weight, ior = p.ior, coat = p.coat_weight,
        trans = p.transmission_weight, sss = p.subsurface_weight, sssr = p.subsurface_radius_mm / 1000.0,
        fuzz = p.sheen_weight, fuzzr = p.sheen_roughness)
}
