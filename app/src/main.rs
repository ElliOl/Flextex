#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no console window on Windows release builds

mod app;
mod detect;
mod dsp;
mod export;
mod grade;
mod icons;
mod material;
mod photometric;
mod pipeline;
mod preview;
mod theme;
mod widgets;
mod synth;
mod worker;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|a| a == "--detect").unwrap_or(false) {
        // flextex --detect <photo> [<photo> ...]: print the material-type guess and its statistics
        for path in &args[2..] {
            match pipeline::load_photo(std::path::Path::new(path)) {
                Ok(ph) => {
                    let t0 = std::time::Instant::now();
                    let g = detect::guess(&ph);
                    println!("detect {} ms", t0.elapsed().as_millis());
                    println!("{path}: {:?} confidence {:.2} ({})\n    {:?}", g.kind, g.confidence, g.why, g.features);
                }
                Err(e) => eprintln!("{path}: {e:#}"),
            }
        }
        return Ok(());
    }
    if args.get(1).map(|a| a == "--cli").unwrap_or(false) {
        if let Err(e) = cli(&args[2..]) {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let opts = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Flextex")
            .with_icon(app_icon())
            .with_inner_size(window_size())
            .with_min_inner_size([940.0, 640.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native("Flextex", opts, Box::new(|cc| Ok(Box::new(app::App::new(cc).with_autotest()))))
}

/// The window / dock icon (the same artwork as the .icns and .ico).
fn app_icon() -> eframe::egui::IconData {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).expect("icon.png").into_rgba8();
    let (width, height) = img.dimensions();
    eframe::egui::IconData { rgba: img.into_raw(), width, height }
}

/// Window size: 1400 x 900, or FLEXTEX_WINDOW="<w>x<h>" (screenshots, tests).
fn window_size() -> [f32; 2] {
    std::env::var("FLEXTEX_WINDOW").ok()
        .and_then(|v| v.split_once('x').and_then(|(w, h)| Some([w.trim().parse().ok()?, h.trim().parse().ok()?])))
        .unwrap_or([1400.0, 900.0])
}

/// Headless: flextex --cli <photo> [<photo2> <photo3> ...] <out_dir> [--kind leather] [--color 9CAF88]
///   [--res 2048] [--name n] [--depth mm] [--lights az[@el],az,auto,...] [--elev 45]
///   [--unique <coverage mm>] [--seed n]   (large non-repeating texture from photo patches)
///   [--procedural <size mm>]              (generated from the photo's statistics; seamless at any size)
///   [--structure plain|grain|weave|cells]  (procedural: default from --kind)
///   [--crop <px>]                         (tile crop size; default 1280, placed by auto crop)
///   [--coat-texture 0..1]                 (coat thickness: 0 = thick, smooth; 1 = thin, follows the relief)
///   [--coat-rough-spread -0.5..0.5]       (thin coat: crevice minus peak roughness, around the coat's own)
///   [--ao-in-color] [--color-var 0..1]    (bake AO into the base color; the photo's color variation)
/// Three or more photos = multi-light capture (fixed camera, light moved between shots).
fn cli(args: &[String]) -> anyhow::Result<()> {
    use material::Kind;
    let flags_at = args.iter().position(|a| a.starts_with("--")).unwrap_or(args.len());
    let pos = &args[..flags_at];
    anyhow::ensure!(pos.len() >= 2, "usage: --cli <photo> [more photos...] <out_dir> [options]");
    let (photos, out) = (&pos[..pos.len() - 1], &pos[pos.len() - 1]);
    anyhow::ensure!(photos.len() != 2, "multi-light capture needs at least 3 photos (got 2)");
    let opt = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let kind = opt("--kind").map(|k| k.to_lowercase()).and_then(|k| {
        Kind::ALL.into_iter().find(|v| format!("{v:?}").to_lowercase() == k)
    }).unwrap_or(Kind::Leather);
    let mut p = pipeline::Params::new();
    let mut m = material::Props::default();
    material::apply_kind(kind, &mut p, &mut m);
    if let Some(c) = opt("--color") {
        let v = u32::from_str_radix(c.trim_start_matches('#'), 16)?;
        p.color = Some([(v >> 16) as u8, (v >> 8) as u8, v as u8]);
    }
    p.ao_in_color |= args.iter().any(|a| a == "--ao-in-color");
    if let Some(v) = opt("--color-var") {
        p.photo_color_var = v.parse::<f32>()?.clamp(0.0, 1.0);
    }
    if let Some(e) = opt("--elev") {
        p.ps_elev = e.parse()?;
    }
    if let Some(l) = opt("--lights") {
        // per photo: "auto", an azimuth the light comes from (0 = right, 90 = bottom), or "az@elevation"
        p.shot_lights = l.split(',').map(|t| -> anyhow::Result<Option<[f32; 2]>> {
            let t = t.trim();
            if t == "auto" || t.is_empty() {
                return Ok(None);
            }
            let mut it = t.split('@');
            let az: f32 = it.next().unwrap_or_default().parse()?;
            let el: f32 = it.next().map(|e| e.parse()).transpose()?.unwrap_or(p.ps_elev);
            Ok(Some([az, el]))
        }).collect::<anyhow::Result<_>>()?;
    }
    let res: usize = opt("--res").map(|r| r.parse()).transpose()?.unwrap_or(2048);
    if let Some(cov) = opt("--unique") {
        p.repeat = pipeline::RepeatMode::Patches;
        p.coverage_mm = cov.parse()?;
    }
    if let Some(cov) = opt("--procedural") {
        p.repeat = pipeline::RepeatMode::Procedural;
        p.coverage_mm = cov.parse()?;
    }
    if let Some(st) = opt("--structure") {
        p.proc_structure = synth::Structure::ALL.into_iter().find(|v| format!("{v:?}").eq_ignore_ascii_case(&st))
            .ok_or_else(|| anyhow::anyhow!("--structure: plain, grain, weave or cells"))?;
    }
    if let Some(sd) = opt("--seed") {
        p.synth_seed = sd.parse()?;
    }
    let name = opt("--name").unwrap_or_else(|| "material".into());
    let t0 = std::time::Instant::now();
    let (ph, stack) = if photos.len() >= 3 {
        let paths: Vec<std::path::PathBuf> = photos.iter().map(std::path::PathBuf::from).collect();
        let (ph, st) = photometric::load_stack(&paths)?;
        (ph, Some(st))
    } else {
        (pipeline::load_photo(std::path::Path::new(&photos[0]))?, None)
    };
    if let Some(c) = opt("--crop") {
        p.crop = c.parse::<usize>()?.min(ph.w.min(ph.h) * 5 / 6);
    }
    let (x, y) = pipeline::auto_crop(&ph, p.full_crop().min(ph.w.min(ph.h)));
    p.crop_x = x;
    p.crop_y = y;
    let t1 = std::time::Instant::now();
    let a = worker::stage_a(&ph, stack.as_ref(), &p);
    let t2 = std::time::Instant::now();
    let b = pipeline::stage_b(&a, &p);
    let t3 = std::time::Instant::now();
    if let Some(st) = &stack {
        let tile = pipeline::tile_mm(&a, &p);
        let ps = worker::ps_info(&a, &b, tile).unwrap_or_default();
        for (i, sh) in st.shots.iter().enumerate() {
            println!("  photo {i} {}: light from {:.0}° at {:.0}° elevation{}  shift ({:+.2}, {:+.2}) px  align fit {:.3}",
                sh.name, ps.lights[i][0], ps.lights[i][1],
                if p.shot_lights.get(i).copied().flatten().is_some() { " (set)" } else if ps.sure[i] { "" } else { " (side from fit)" },
                sh.shift[0], sh.shift[1], sh.align_conf);
        }
        match ps.residual {
            Some(r) => println!("photometric: {} photos, fit residual {:.1}%, {:.1}% samples rejected, measured depth {:.3} mm",
                st.shots.len(), r * 100.0, ps.rejected * 100.0, ps.measured_depth_mm),
            None => println!("photometric: 3 photos (exact fit, no residual), {:.1}% rejected, measured depth {:.3} mm",
                ps.rejected * 100.0, ps.measured_depth_mm),
        }
        if opt("--depth").is_none() && ps.measured_depth_mm > 0.0 {
            m.depth_mm = ps.measured_depth_mm;
        }
    }
    if let Some(d) = opt("--depth") {
        m.depth_mm = d.parse()?;
    }
    if let Some(c) = opt("--coat-texture") {
        m.coat_texture = c.parse::<f32>()?.clamp(0.0, 1.0);
    }
    if let Some(c) = opt("--coat-rough-spread") {
        m.coat_rough_spread = c.parse::<f32>()?.clamp(-0.5, 0.5);
    }
    let maps = if p.synthesized() {
        // large non-repeating texture: quilt a bigger source area of the photo
        let mm_src = pipeline::tile_mm(&a, &p) / a.t as f32;
        let q = synth::source_params(&p, ph.w, ph.h);
        let a2 = worker::stage_a(&ph, stack.as_ref(), &q);
        let b2 = pipeline::stage_b(&a2, &q);
        let ts = std::time::Instant::now();
        let sp = synth::SynthParams { coverage_mm: p.coverage_mm, seed: p.synth_seed, rotate: p.synth_rotate, structure: p.proc_structure, tune: p.proc_tune };
        let f = if p.repeat == pipeline::RepeatMode::Procedural {
            synth::procedural(&ph, &q, &a2, &b2, mm_src, &sp, res, p.proc_hist)
        } else {
            synth::synthesize(&a2, &b2, mm_src, &sp, res)
        };
        println!("synthesized {res}px covering {} mm ({:.3} mm/px, photo {:.3} mm/px, source area {} px) in {} ms",
            p.coverage_mm, p.coverage_mm / res as f32, mm_src, a2.t, ts.elapsed().as_millis());
        pipeline::maps_from_fields(&ph, &f, &p, m.depth_mm)
    } else {
        pipeline::make_maps(&ph, &a, &b, &p, m.depth_mm, res)
    };
    let t4 = std::time::Instant::now();
    let view = preview::View { size: 512, ..Default::default() };
    let px = preview::render(&maps, &m, &view, 4);
    let img = image::RgbImage::from_fn(512, 512, |x, y| {
        let i = ((y * 512 + x) * 4) as usize;
        image::Rgb([px[i], px[i + 1], px[i + 2]])
    });
    let t5 = std::time::Instant::now();
    let o = export::Options { name, png: true, u3m: true, glb: true, mtlx: true, u3m_displacement: false };
    let files = export::export_all(std::path::Path::new(out), &o, &maps, &m, &img, serde_json::json!({"kind": format!("{kind:?}"), "photos": photos, "depth_mm": m.depth_mm,
        "coat_texture": m.coat_texture, "coat_rough_spread": m.coat_rough_spread}))?;
    let ms = |a: std::time::Instant, b: std::time::Instant| (b - a).as_millis();
    println!("kind {kind:?}  crop ({x},{y}) t={} period={:.2}px light_from={:.1}deg aniso={:.3} match={:.3} tile={:.1}mm tilt={:.1}deg",
        a.t, a.period, b.light_from_deg, a.aniso, b.match_corr, maps.tile_mm, maps.rms_tilt_deg);
    println!("load {}ms  A {}ms  B {}ms  maps {}ms  render {}ms  export {}ms  ({} files)",
        ms(t0, t1), ms(t1, t2), ms(t2, t3), ms(t3, t4), ms(t4, t5), ms(t5, std::time::Instant::now()), files.len());
    Ok(())
}
