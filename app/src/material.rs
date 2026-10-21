//! Material model: an OpenPBR-style parameter set (what KeyShot, U3M, glTF and MaterialX all map to)
//! plus material-type presets that set both these values and the texture-recovery settings.

use crate::pipeline::Params;
use crate::synth::Structure;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Leather,
    Fabric,
    Velvet,
    Wood,
    Stone,
    Ceramic,
    PlasticMatte,
    PlasticGloss,
    Rubber,
    Paint,
    PowderCoat,
    CarPaint,
    Anodized,
    Metal,
    Chrome,
    Clear,
    Translucent,
    Emissive,
    Paper,
    Other,
}

impl Kind {
    pub const ALL: [Kind; 20] = [
        Kind::Leather, Kind::Fabric, Kind::Velvet, Kind::Wood, Kind::Stone, Kind::Ceramic,
        Kind::PlasticMatte, Kind::PlasticGloss, Kind::Rubber, Kind::Paint, Kind::PowderCoat, Kind::CarPaint,
        Kind::Anodized, Kind::Metal, Kind::Chrome, Kind::Clear, Kind::Translucent, Kind::Emissive,
        Kind::Paper, Kind::Other,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Kind::Leather => "Leather / leatherette",
            Kind::Fabric => "Fabric / woven textile",
            Kind::Velvet => "Velvet / suede / felt",
            Kind::Wood => "Wood",
            Kind::Stone => "Stone / terrazzo / concrete",
            Kind::Ceramic => "Glazed ceramic",
            Kind::PlasticMatte => "Plastic, matte / textured",
            Kind::PlasticGloss => "Plastic, glossy",
            Kind::Rubber => "Rubber / silicone",
            Kind::Paint => "Paint (gloss / satin)",
            Kind::PowderCoat => "Powder coat",
            Kind::CarPaint => "Car paint (metallic + clear coat)",
            Kind::Anodized => "Anodized aluminum",
            Kind::Metal => "Bare / brushed metal",
            Kind::Chrome => "Chrome / polished metal",
            Kind::Clear => "Clear glass / clear plastic",
            Kind::Translucent => "Translucent / frosted plastic",
            Kind::Emissive => "Emissive (LED, backlit, screen)",
            Kind::Paper => "Paper / card",
            Kind::Other => "Other",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Kind::Leather => "Uniform color; the grain is geometry. Satin sheen.",
            Kind::Fabric => "Directional weave, varied yarn color, soft sheen.",
            Kind::Velvet => "Strong rim sheen from the pile; very rough.",
            Kind::Wood => "Color variation is the grain; shallow relief.",
            Kind::Stone => "Real color speckle; rough unless polished.",
            Kind::Ceramic => "Color body under a glossy glaze (clear coat).",
            Kind::PlasticMatte => "Molded texture, dielectric, satin.",
            Kind::PlasticGloss => "Smooth, glossy dielectric.",
            Kind::Rubber => "Very rough, dark-ish, slight soft sheen.",
            Kind::Paint => "Dielectric paint film; texture is the brush/roller pattern.",
            Kind::PowderCoat => "Fine orange-peel texture, satin dielectric.",
            Kind::CarPaint => "Metallic base under a glossy clear coat.",
            Kind::Anodized => "Metallic; the dye colors the reflection itself.",
            Kind::Metal => "Metallic; color comes from the metal.",
            Kind::Chrome => "Mirror-like metal; texture only in the normals.",
            Kind::Clear => "Transmissive; the color tints light passing through.",
            Kind::Translucent => "Light scatters inside (subsurface); soft glow when backlit.",
            Kind::Emissive => "Gives off light; texture can mask the glow.",
            Kind::Paper => "Very matte, fine fibers, a little translucent.",
            Kind::Other => "Neutral starting point.",
        }
    }
}

/// One scalar material property as a UI control.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Knob {
    Metalness,
    Specular,
    Ior,
    Coat,
    CoatRoughness,
    CoatTexture,
    CoatRoughSpread,
    Sheen,
    SheenRoughness,
    Transmission,
    Subsurface,
    Scatter,
    Emission,
}

impl Knob {
    pub const ALL: [Knob; 13] = [
        Knob::Metalness, Knob::Specular, Knob::Ior, Knob::Coat, Knob::CoatRoughness, Knob::CoatTexture,
        Knob::CoatRoughSpread, Knob::Sheen, Knob::SheenRoughness, Knob::Transmission, Knob::Subsurface,
        Knob::Scatter, Knob::Emission,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Knob::Metalness => "Metalness",
            Knob::Specular => "Specular",
            Knob::Ior => "IOR",
            Knob::Coat => "Clear coat",
            Knob::CoatRoughness => "Coat roughness",
            Knob::CoatTexture => "Coat thickness",
            Knob::CoatRoughSpread => "Coat rougher",
            Knob::Sheen => "Sheen",
            Knob::SheenRoughness => "Sheen roughness",
            Knob::Transmission => "Transmission",
            Knob::Subsurface => "Subsurface",
            Knob::Scatter => "Scatter distance (mm)",
            Knob::Emission => "Emission",
        }
    }
    pub fn tip(self) -> &'static str {
        match self {
            Knob::Metalness => "1 for metals, 0 for paint and plastic.",
            Knob::Specular => "Strength of the reflection on non-metals.",
            Knob::Ior => "Light bending: 1.5 glass and plastic, 1.33 water.",
            Knob::Coat => "Clear layer on top: lacquer, glaze, clear coat.",
            Knob::CoatRoughness => "0 = mirror-like coat, higher = satin coat.",
            Knob::CoatTexture => "Thick: a smooth layer over the texture. Thin: the coat follows the texture, so the material itself looks glossy.",
            Knob::CoatRoughSpread => "Which part of the coat is rougher: towards Crevices for a coat glossy on the tops and dull in the grooves, towards Peaks for one worn dull on the tops. The middle is even.",
            Knob::Sheen => "Soft rim of light from fibers (fabric, velvet).",
            Knob::SheenRoughness => "Lower = tighter, brighter rim.",
            Knob::Transmission => "See-through: glass, clear plastic. The base color tints it.",
            Knob::Subsurface => "Light scatters inside: frosted plastic, wax, paper.",
            Knob::Scatter => "How far light travels inside.",
            Knob::Emission => "Glow. 1 is about as bright as a lit white surface.",
        }
    }
    /// The control only does something once this other property is on.
    pub fn parent(self) -> Option<Knob> {
        match self {
            Knob::CoatRoughness | Knob::CoatTexture => Some(Knob::Coat),
            // a thick coat is a flat layer: it has no peaks and crevices of its own
            Knob::CoatRoughSpread => Some(Knob::CoatTexture),
            Knob::SheenRoughness => Some(Knob::Sheen),
            Knob::Scatter => Some(Knob::Subsurface),
            Knob::Ior => Some(Knob::Transmission),
            _ => None,
        }
    }
    pub fn get(self, m: &Props) -> f32 {
        match self {
            Knob::Metalness => m.metalness,
            Knob::Specular => m.specular_weight,
            Knob::Ior => m.ior,
            Knob::Coat => m.coat_weight,
            Knob::CoatRoughness => m.coat_roughness,
            Knob::CoatTexture => m.coat_texture,
            Knob::CoatRoughSpread => m.coat_rough_spread,
            Knob::Sheen => m.sheen_weight,
            Knob::SheenRoughness => m.sheen_roughness,
            Knob::Transmission => m.transmission_weight,
            Knob::Subsurface => m.subsurface_weight,
            Knob::Scatter => m.subsurface_radius_mm,
            Knob::Emission => m.emission_strength,
        }
    }
    pub fn get_mut(self, m: &mut Props) -> &mut f32 {
        match self {
            Knob::Metalness => &mut m.metalness,
            Knob::Specular => &mut m.specular_weight,
            Knob::Ior => &mut m.ior,
            Knob::Coat => &mut m.coat_weight,
            Knob::CoatRoughness => &mut m.coat_roughness,
            Knob::CoatTexture => &mut m.coat_texture,
            Knob::CoatRoughSpread => &mut m.coat_rough_spread,
            Knob::Sheen => &mut m.sheen_weight,
            Knob::SheenRoughness => &mut m.sheen_roughness,
            Knob::Transmission => &mut m.transmission_weight,
            Knob::Subsurface => &mut m.subsurface_weight,
            Knob::Scatter => &mut m.subsurface_radius_mm,
            Knob::Emission => &mut m.emission_strength,
        }
    }
    /// the property does something: its parent, if any, is switched on (and active itself)
    pub fn active(self, m: &Props) -> bool {
        self.parent().is_none_or(|p| p.get(m) > 0.0 && p.active(m))
    }
}

impl Kind {
    /// The few material properties worth showing up front for this type, under the type's own
    /// name for them. Everything else stays under Advanced.
    pub fn knobs(self) -> &'static [(Knob, &'static str)] {
        match self {
            Kind::Leather => &[(Knob::Sheen, "Sheen")],
            Kind::Fabric => &[(Knob::Sheen, "Sheen"), (Knob::Metalness, "Metallic yarn")],
            Kind::Stone => &[(Knob::Coat, "Polish"), (Knob::CoatRoughness, "Polish roughness"),
                (Knob::CoatTexture, "Polish thickness"), (Knob::CoatRoughSpread, "Polish rougher")],
            Kind::Velvet => &[(Knob::Sheen, "Sheen"), (Knob::SheenRoughness, "Sheen roughness")],
            Kind::Wood => &[(Knob::Coat, "Lacquer"), (Knob::CoatRoughness, "Lacquer roughness"),
                (Knob::CoatTexture, "Lacquer thickness"), (Knob::CoatRoughSpread, "Lacquer rougher")],
            Kind::Ceramic => &[(Knob::CoatRoughness, "Glaze roughness"), (Knob::CoatTexture, "Glaze thickness"),
                (Knob::CoatRoughSpread, "Glaze rougher")],
            Kind::CarPaint => &[(Knob::Metalness, "Metallic flake"), (Knob::CoatRoughness, "Clear coat roughness"),
                (Knob::CoatTexture, "Clear coat thickness"), (Knob::CoatRoughSpread, "Clear coat rougher")],
            Kind::Clear => &[(Knob::Ior, "IOR")],
            Kind::Translucent => &[(Knob::Subsurface, "Subsurface"), (Knob::Scatter, "Scatter distance (mm)")],
            Kind::Emissive => &[(Knob::Emission, "Glow strength")],
            _ => &[],
        }
    }
}

/// Scalar (non-texture) material properties, OpenPBR naming.
#[derive(Clone, PartialEq, Debug)]
pub struct Props {
    pub metalness: f32,
    pub specular_weight: f32,
    pub ior: f32,
    pub coat_weight: f32,
    pub coat_roughness: f32,
    pub coat_texture: f32, // 0 = a smooth coat over the relief, 1 = the coat follows the relief (its normal)
    pub coat_rough_spread: f32, // coat roughness in the crevices minus on the peaks, around `coat_roughness`
    pub transmission_weight: f32,
    pub subsurface_weight: f32,
    pub subsurface_radius_mm: f32,
    pub sheen_weight: f32,
    pub sheen_roughness: f32,
    pub emission_strength: f32, // relative units (1 = about as bright as a lit white surface)
    pub emission_color: [u8; 3],
    pub emission_textured: bool, // modulate emission by the base colour texture
    pub depth_mm: f32, // peak-to-valley relief (6 sigma of height): drives normals, height & displacement
}

impl Default for Props {
    fn default() -> Self {
        Props {
            metalness: 0.0, specular_weight: 1.0, ior: 1.5, coat_weight: 0.0, coat_roughness: 0.05, coat_texture: 0.0,
            coat_rough_spread: 0.0, transmission_weight: 0.0, subsurface_weight: 0.0, subsurface_radius_mm: 2.0,
            sheen_weight: 0.0, sheen_roughness: 0.4, emission_strength: 0.0, emission_color: [255, 255, 255],
            emission_textured: true, depth_mm: 0.3,
        }
    }
}

impl Props {
    /// The coat's roughness spread in effect: 0 while the coat is off or thick (a flat layer).
    pub fn coat_spread(&self) -> f32 {
        if Knob::CoatRoughSpread.active(self) { self.coat_rough_spread } else { 0.0 }
    }
    /// The coat's roughness at a pixel `peak` of the way from crevice (0) to peak (1), see
    /// `Maps::peak`: `coat_roughness` on average, shifted by the spread like the base roughness.
    pub fn coat_rough_at(&self, peak: f32) -> f32 {
        (self.coat_roughness + self.coat_spread() * (0.5 - peak)).clamp(0.0, 1.0)
    }
}

/// Apply a material type: sets scalar props and the look-related texture settings.
/// Crop, colour, light and scale choices are left alone.
pub fn apply_kind(kind: Kind, p: &mut Params, m: &mut Props) {
    *m = Props::default();
    // (rough peak, rough crevice, sfs_mix, iso, tone, photo colour var, ao, grain mm, depth mm)
    let t = match kind {
        Kind::Leather => (0.52, 0.72, 0.8, 0.5, 0.25, 0.0, 0.6, 1.3, 0.221),
        Kind::Fabric => (0.75, 0.92, 0.6, 0.2, 0.30, 0.6, 0.8, 0.8, 0.176),
        Kind::Velvet => (0.85, 0.95, 0.5, 0.5, 0.15, 0.4, 0.5, 0.3, 0.0294),
        Kind::Wood => (0.45, 0.65, 0.6, 0.0, 0.10, 1.0, 0.3, 3.0, 0.216),
        Kind::Stone => (0.72, 0.92, 0.7, 0.5, 0.20, 0.9, 0.7, 2.0, 0.49),
        Kind::Ceramic => (0.35, 0.50, 0.7, 0.5, 0.05, 0.8, 0.2, 1.0, 0.0588),
        Kind::PlasticMatte => (0.40, 0.58, 0.8, 0.5, 0.10, 0.1, 0.4, 0.5, 0.0588),
        Kind::PlasticGloss => (0.08, 0.16, 0.8, 0.5, 0.05, 0.1, 0.2, 0.5, 0.0245),
        Kind::Rubber => (0.75, 0.90, 0.8, 0.5, 0.10, 0.1, 0.5, 0.6, 0.0882),
        Kind::Paint => (0.20, 0.35, 0.8, 0.5, 0.05, 0.2, 0.3, 1.0, 0.0588),
        Kind::PowderCoat => (0.38, 0.50, 0.8, 0.5, 0.05, 0.1, 0.2, 0.6, 0.049),
        Kind::CarPaint => (0.35, 0.45, 0.8, 0.5, 0.02, 0.1, 0.1, 0.5, 0.0118),
        Kind::Anodized => (0.28, 0.40, 0.8, 0.5, 0.05, 0.2, 0.2, 0.3, 0.0181),
        Kind::Metal => (0.25, 0.45, 0.8, 0.5, 0.05, 0.5, 0.3, 0.5, 0.049),
        Kind::Chrome => (0.03, 0.08, 0.8, 0.5, 0.0, 0.1, 0.1, 0.5, 0.0176),
        Kind::Clear => (0.02, 0.10, 0.8, 0.5, 0.0, 0.0, 0.0, 0.8, 0.0588),
        Kind::Translucent => (0.40, 0.60, 0.8, 0.5, 0.05, 0.1, 0.1, 0.5, 0.049),
        Kind::Emissive => (0.40, 0.60, 0.7, 0.5, 0.05, 0.8, 0.1, 0.5, 0.0343),
        Kind::Paper => (0.80, 0.92, 0.6, 0.5, 0.15, 0.7, 0.4, 0.3, 0.0294),
        Kind::Other => (0.50, 0.70, 0.7, 0.5, 0.20, 0.5, 0.5, 1.0, 0.147),
    };
    p.rough_peak = t.0;
    p.rough_crevice = t.1;
    p.sfs_mix = t.2;
    p.iso = t.3;
    p.tone_from_height = t.4;
    p.photo_color_var = t.5;
    p.ao = t.6;
    p.grain_mm = t.7;
    m.depth_mm = t.8;
    // quilting may rotate patches only where the material has no direction
    p.synth_rotate = !matches!(kind, Kind::Wood | Kind::Fabric | Kind::Metal);
    // what the procedural engine builds on top of the photo's statistics
    p.proc_tune = Default::default();
    p.proc_structure = match kind {
        Kind::Wood => Structure::Grain,
        Kind::Fabric => Structure::Weave,
        Kind::Leather => Structure::Cells,
        Kind::Stone => Structure::Flecks,
        _ => Structure::Plain,
    };
    match kind {
        Kind::Leather => m.sheen_weight = 0.15,
        Kind::Fabric => { m.sheen_weight = 0.5; m.sheen_roughness = 0.5; }
        Kind::Velvet => { m.sheen_weight = 1.0; m.sheen_roughness = 0.3; m.specular_weight = 0.4; }
        // a thin lacquer follows the grain; a glaze partly fills the body's texture
        Kind::Wood => { m.coat_weight = 0.0; m.coat_roughness = 0.15; m.coat_texture = 0.6; }
        Kind::Ceramic => { m.coat_weight = 1.0; m.coat_roughness = 0.03; m.coat_texture = 0.3; }
        Kind::PlasticGloss => m.ior = 1.49,
        Kind::Rubber => { m.specular_weight = 0.6; m.sheen_weight = 0.1; m.ior = 1.52; }
        Kind::Paint => m.ior = 1.5,
        Kind::CarPaint => { m.metalness = 0.6; m.coat_weight = 1.0; m.coat_roughness = 0.02; }
        Kind::Anodized => m.metalness = 1.0,
        Kind::Metal => m.metalness = 1.0,
        Kind::Chrome => m.metalness = 1.0,
        Kind::Clear => { m.transmission_weight = 1.0; m.ior = 1.5; }
        Kind::Translucent => { m.subsurface_weight = 0.8; m.subsurface_radius_mm = 4.0; m.transmission_weight = 0.0; }
        Kind::Emissive => { m.emission_strength = 1.0; m.emission_textured = true; }
        Kind::Paper => { m.subsurface_weight = 0.2; m.subsurface_radius_mm = 0.5; m.specular_weight = 0.5; }
        _ => {}
    }
}
