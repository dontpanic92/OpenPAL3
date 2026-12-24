//! PAL5 `MapInfo.ini` per-map config decoder (sun light, visibility, and atmosphere).
//!
//! `Config/Data.pkg::\MapInfo.ini` can provide an explicit sun position.
//! Each map is a numbered `[N]` section keyed by `Name=`; the
//! relevant fields are reverse-engineered clean-room from the unpacked
//! `Pal5.exe` map loader (`fcn.0072ef10`, which reads `sunX/sunY/sunZ` into the
//! map struct alongside `Ambient`, `DLit`, `HDRExp`, etc.):
//!
//! ```ini
//! [22]
//! Name=kuangfengzhai
//! MidMapArray=3808,0,1420,5120,6530   ; (cx, _, _, sizeX, sizeZ)
//! Ambient=0.65
//! DLit=0.6
//! ; no sunX/sunY/sunZ -> use envinfo.env angles
//! ```
//!
//! `sunX/sunY/sunZ` are integer **world-space positions**; the sun direction
//! used for lighting is `normalize((sunX,sunY,sunZ) - mapCenter)` with the map
//! centre taken from `MidMapArray` (sizeX/2, 0, sizeZ/2). Most maps (including
//! `kuangfengzhai`) ship *no* sun fields; the opening's retail terrain light
//! vector matches the angles in `envinfo.env`.

use std::collections::HashMap;

pub const DEFAULT_VIS_LEN_SCALE: u32 = 5000;
pub const DEFAULT_SCENE_LIT: f32 = 7.0;

/// Per-map sun lighting parsed from `MapInfo.ini`.
#[derive(Debug, Clone)]
pub struct MapSun {
    /// Unit direction from the ground toward the sun (engine LH Y-up world),
    /// or `None` when the map ships no `sunX/sunY/sunZ`.
    pub direction: Option<[f32; 3]>,
    /// Fixed position of the visible sun model when all three coordinates are nonzero.
    pub position: Option<[f32; 3]>,
    /// Scale of the environment ambient color (`Ambient`).
    pub ambient_scale: f32,
    /// Scale of the environment directional light color (`DLit`).
    pub sun_scale: f32,
    /// Per-map material-ambient blend weight (`PreLit`, `MapInfo + 0x394`, default `1.0`).
    pub pre_lit: f32,
    /// PAL5Q cinematic material-ambient blend weight (`SceneLit`, `MapInfo + 0x5c8`).
    pub scene_lit: f32,
    /// Scale of sun RGB used for rigid gloss (`Reflection`).
    pub gloss_specular: f32,
    /// Fraction of grass tint retained in full shadow (`Ambient`, or 1 for `UnderWater`).
    pub grass_shadow_ambient: f32,
    /// Base visibility distance before applying the user's `VisibleRange` percentage.
    pub vis_len_scale: u32,
    /// Explicit override of the environment's distance fog.
    pub use_fog: Option<bool>,
    /// `Shadow=0` disables the map's directional shadow-map path.
    pub use_shadows: bool,
    /// Sky rotation in tenths of a degree per second (`SkyRot`).
    pub sky_rotation: Option<i32>,
    /// Radial light scattering exposure, separate from distance fog and HDR.
    /// A nonpositive exposure disables the pass.
    pub scatter_exposure: f32,
}

/// Parsed `MapInfo.ini`: sun config by internal name and display names by map ID.
pub struct MapInfoFile {
    maps: HashMap<String, MapSun>,
    display_names: HashMap<i32, String>,
}

impl MapInfoFile {
    /// Parse decoded `MapInfo.ini` text. Decode as GBK to retain localized labels.
    pub fn parse(text: &str) -> Self {
        let mut maps = HashMap::new();
        let mut display_names = HashMap::new();
        let mut name: Option<String> = None;
        let mut display = (None, None);
        let mut sun = [None, None, None];
        let mut center = (2560.0f32, 2560.0f32);
        let mut ambient_scale = 1.0;
        let mut sun_scale = 1.0;
        let mut pre_lit = 1.0;
        let mut scene_lit = DEFAULT_SCENE_LIT;
        let mut gloss_specular = 0.0;
        let mut underwater = false;
        let mut vis_len_scale = DEFAULT_VIS_LEN_SCALE;
        let mut use_fog = None;
        let mut use_shadows = true;
        let mut scatter_exp = 0;
        let mut sky_rotation = None;

        let mut flush = |name: &mut Option<String>,
                         display: &mut (Option<i32>, Option<&str>),
                         sun: &mut [Option<f32>; 3],
                         center: (f32, f32),
                         ambient_scale,
                         sun_scale,
                         pre_lit,
                         scene_lit,
                         gloss_specular,
                         underwater,
                         vis_len_scale,
                         use_fog,
                         use_shadows,
                         sky_rotation,
                         scatter_exp: i32| {
            if let (Some(id), Some(label)) = std::mem::take(display) {
                display_names.insert(id, label.to_owned());
            }
            if let Some(n) = name.take() {
                let position = match *sun {
                    [Some(x), Some(y), Some(z)]
                        if [x, y, z].into_iter().all(|v| v.is_finite() && v != 0.0) =>
                    {
                        Some([x, y, z])
                    }
                    _ => None,
                };
                let direction = match (sun[0], sun[1], sun[2]) {
                    (Some(x), Some(y), Some(z)) => {
                        let v = [x - center.0, y, z - center.1];
                        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                        if len > 1e-3 {
                            Some([v[0] / len, v[1] / len, v[2] / len])
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                maps.insert(
                    n,
                    MapSun {
                        direction,
                        position,
                        ambient_scale,
                        sun_scale,
                        pre_lit,
                        scene_lit,
                        gloss_specular,
                        grass_shadow_ambient: if underwater { 1.0 } else { ambient_scale },
                        vis_len_scale,
                        use_fog,
                        use_shadows,
                        sky_rotation,
                        scatter_exposure: if scatter_exp == 0 {
                            0.03
                        } else {
                            (f64::from(scatter_exp) * 0.01) as f32
                        },
                    },
                );
            }
            *sun = [None, None, None];
        };

        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                flush(
                    &mut name,
                    &mut display,
                    &mut sun,
                    center,
                    ambient_scale,
                    sun_scale,
                    pre_lit,
                    scene_lit,
                    gloss_specular,
                    underwater,
                    vis_len_scale,
                    use_fog,
                    use_shadows,
                    sky_rotation,
                    scatter_exp,
                );
                center = (2560.0, 2560.0);
                ambient_scale = 1.0;
                sun_scale = 1.0;
                pre_lit = 1.0;
                scene_lit = DEFAULT_SCENE_LIT;
                gloss_specular = 0.0;
                underwater = false;
                vis_len_scale = DEFAULT_VIS_LEN_SCALE;
                use_fog = None;
                use_shadows = true;
                scatter_exp = 0;
                sky_rotation = None;
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "ID" => display.0 = v.parse().ok(),
                "DesTxt" => display.1 = (!v.is_empty()).then_some(v),
                "Name" => name = Some(v.to_string()),
                "sunX" => sun[0] = v.parse().ok(),
                "sunY" => sun[1] = v.parse().ok(),
                "sunZ" => sun[2] = v.parse().ok(),
                "Ambient" => {
                    if let Ok(value) = v.parse::<f32>()
                        && value.is_finite()
                    {
                        ambient_scale = value;
                    }
                }
                "DLit" => {
                    if let Ok(value) = v.parse::<f32>()
                        && value.is_finite()
                    {
                        sun_scale = value;
                    }
                }
                "PreLit" => {
                    if let Ok(value) = v.parse::<f32>()
                        && value.is_finite()
                    {
                        pre_lit = value;
                    }
                }
                "SceneLit" => {
                    if let Ok(value) = v.parse::<f32>()
                        && value.is_finite()
                    {
                        scene_lit = value;
                    }
                }
                "Reflection" => {
                    if let Ok(value) = v.parse::<f32>()
                        && value.is_finite()
                    {
                        gloss_specular = value;
                    }
                }
                "UnderWater" => underwater = v.parse::<i32>().is_ok_and(|value| value != 0),
                "UseFog" => use_fog = v.parse::<i32>().ok().map(|value| value != 0),
                _ if k.eq_ignore_ascii_case("Shadow") => {
                    use_shadows = v.parse::<i32>().map_or(true, |value| value != 0);
                }
                "SkyRot" => sky_rotation = v.parse().ok(),
                _ if k.eq_ignore_ascii_case("ScatterExp") => {
                    scatter_exp = v.parse().unwrap_or_default();
                }
                "VisLenScale" => {
                    vis_len_scale = v
                        .parse()
                        .ok()
                        .filter(|&value| value != 0)
                        .unwrap_or(DEFAULT_VIS_LEN_SCALE);
                }
                "MidMapArray" => {
                    let n: Vec<f32> = v.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                    if n.len() >= 5 {
                        center = (n[3] * 0.5, n[4] * 0.5);
                    }
                }
                _ => {}
            }
        }
        flush(
            &mut name,
            &mut display,
            &mut sun,
            center,
            ambient_scale,
            sun_scale,
            pre_lit,
            scene_lit,
            gloss_specular,
            underwater,
            vis_len_scale,
            use_fog,
            use_shadows,
            sky_rotation,
            scatter_exp,
        );
        Self {
            maps,
            display_names,
        }
    }

    /// Sun config for a map by `Name`, if listed.
    pub fn sun(&self, map_name: &str) -> Option<&MapSun> {
        self.maps.get(map_name)
    }

    pub fn display_name(&self, map_id: i32) -> Option<&str> {
        self.display_names.get(&map_id).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sky_rotation_preserves_signed_values_zero_and_missing_sections() {
        let maps = super::MapInfoFile::parse(
            "[1]\nName=backward\nSkyRot=-7\n[2]\nName=still\nSkyRot=0\n[3]\nName=unset\n",
        );
        assert_eq!(maps.sun("backward").unwrap().sky_rotation, Some(-7));
        assert_eq!(maps.sun("still").unwrap().sky_rotation, Some(0));
        assert_eq!(maps.sun("unset").unwrap().sky_rotation, None);
    }

    #[test]
    fn pre_lit_defaults_to_one_and_parses_finite_floats() {
        let maps = super::MapInfoFile::parse(
            "[1]\nName=custom\nPreLit=0.4\n[2]\nName=unset\n[3]\nName=zero\nPreLit=0.0\n",
        );
        assert!((maps.sun("custom").unwrap().pre_lit - 0.4).abs() < 1e-6);
        assert!((maps.sun("unset").unwrap().pre_lit - 1.0).abs() < 1e-6);
        assert_eq!(maps.sun("zero").unwrap().pre_lit, 0.0);
    }

    #[test]
    fn scene_lit_is_independent_of_prelit_and_defaults_per_map() {
        let maps = MapInfoFile::parse(
            "[1]\nName=custom\nSceneLit=2.25\nPreLit=0.5\n\
             [2]\nName=unset\n[3]\nName=invalid\nSceneLit=NaN\n[4]\nName=zero\nSceneLit=0\n",
        );
        assert_eq!(maps.sun("custom").unwrap().scene_lit, 2.25);
        assert_eq!(maps.sun("custom").unwrap().pre_lit, 0.5);
        assert_eq!(maps.sun("unset").unwrap().scene_lit, 7.0);
        assert_eq!(maps.sun("invalid").unwrap().scene_lit, 7.0);
        assert_eq!(maps.sun("zero").unwrap().scene_lit, 0.0);
    }

    use super::*;

    #[test]
    fn display_name_uses_map_id_without_leaking_across_sections() {
        let maps = MapInfoFile::parse(
            "[6]\nID=7\nDesTxt=猿啼峰\nName=test\n\
             [8]\nID=9\nName=unlabeled\n\
             [10]\nDesTxt=仙竹林\nID=11",
        );
        assert_eq!(maps.display_name(7), Some("猿啼峰"));
        assert_eq!(maps.display_name(6), None);
        assert_eq!(maps.display_name(9), None);
        assert_eq!(maps.display_name(11), Some("仙竹林"));
    }

    #[test]
    fn map_light_scales_reset_and_underwater_only_overrides_grass() {
        let maps = MapInfoFile::parse(
            "[9998]\nName=jiemian\nAmbient=0.8\nDLit=1.3\nReflection=0.5\n\
             [1]\nName=underwater\nAmbient=0.4\nDLit=NaN\nUnderWater=1\n",
        );
        let harbor = maps.sun("jiemian").unwrap();
        assert_eq!((harbor.ambient_scale, harbor.sun_scale), (0.8, 1.3));
        assert_eq!(harbor.gloss_specular, 0.5);
        let underwater = maps.sun("underwater").unwrap();
        assert_eq!((underwater.ambient_scale, underwater.sun_scale), (0.4, 1.0));
        assert_eq!(underwater.grass_shadow_ambient, 1.0);
        assert_eq!(underwater.gloss_specular, 0.0);
    }

    #[test]
    fn distance_fog_override_does_not_leak_between_maps() {
        let maps = MapInfoFile::parse(
            "[9998]\nName=jiemian\nUseFog=0\n[1]\nName=default\n[2]\nName=foggy\nUseFog=1\n",
        );
        assert_eq!(maps.sun("jiemian").unwrap().use_fog, Some(false));
        assert_eq!(maps.sun("default").unwrap().use_fog, None);
        assert_eq!(maps.sun("foggy").unwrap().use_fog, Some(true));
    }

    #[test]
    fn directional_shadow_setting_defaults_on_for_each_map() {
        let maps = MapInfoFile::parse(
            "[1]\nName=disabled\nShadow=0\n[2]\nName=default\n[3]\nName=enabled\nShadow=1\n",
        );
        assert!(!maps.sun("disabled").unwrap().use_shadows);
        assert!(maps.sun("default").unwrap().use_shadows);
        assert!(maps.sun("enabled").unwrap().use_shadows);
    }

    #[test]
    fn scatter_exposure_is_independent_of_fog_and_defaults_per_map() {
        let maps = MapInfoFile::parse(
            "[9998]\nName=jiemian\nUseFog=0\nscatterExp=12\n\
             [1]\nName=default\n\
             [2]\nName=zero\nScatterExp=0\n\
             [3]\nName=disabled\nScatterExp=-1\n",
        );
        let harbor = maps.sun("jiemian").unwrap();
        assert_eq!(harbor.use_fog, Some(false));
        assert_eq!(harbor.scatter_exposure, 0.12);
        assert_eq!(maps.sun("default").unwrap().scatter_exposure, 0.03);
        assert_eq!(maps.sun("zero").unwrap().scatter_exposure, 0.03);
        assert_eq!(maps.sun("disabled").unwrap().scatter_exposure, -0.01);
    }

    #[test]
    fn map_with_sun_normalizes_relative_to_center() {
        let ini = "[12]\nName=qingmucun\nMidMapArray=6029,780,340,4640,4200\nsunX=4476\nsunY=2120\nsunZ=2403\n";
        let mi = MapInfoFile::parse(ini);
        assert_eq!(
            mi.sun("qingmucun").unwrap().position,
            Some([4476., 2120., 2403.])
        );
        let d = mi.sun("qingmucun").unwrap().direction.unwrap();
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        assert!((len - 1.0).abs() < 1e-4);
        assert!(d[1] > 0.4, "sun should be high overhead, got {d:?}");
    }

    #[test]
    fn map_without_sun_has_no_direction() {
        let ini = "[22]\nName=kuangfengzhai\nAmbient=0.65\nDLit=0.6\n[23]\nName=other\n";
        let mi = MapInfoFile::parse(ini);
        let map = mi.sun("kuangfengzhai").unwrap();
        assert!(map.direction.is_none());
        assert_eq!(map.grass_shadow_ambient, 0.65);
        assert_eq!(mi.sun("other").unwrap().grass_shadow_ambient, 1.0);
    }

    #[test]
    fn underwater_overrides_ambient_without_leaking_to_other_maps() {
        let maps = MapInfoFile::parse(
            "[1]\nName=water\nUnderWater=1\nAmbient=0.4\n\
             [2]\nName=land\nAmbient=0.6\n\
             [3]\nName=shore\nAmbient=0.7\nUnderWater=0\n",
        );
        assert_eq!(maps.sun("water").unwrap().grass_shadow_ambient, 1.0);
        assert_eq!(maps.sun("land").unwrap().grass_shadow_ambient, 0.6);
        assert_eq!(maps.sun("shore").unwrap().grass_shadow_ambient, 0.7);
    }

    #[test]
    fn visibility_scale_defaults_per_map() {
        let maps = MapInfoFile::parse(
            "[1]\nName=near\nVisLenScale=4000\n[2]\nName=default\n[3]\nName=zero\nVisLenScale=0",
        );
        assert_eq!(maps.sun("near").unwrap().vis_len_scale, 4000);
        assert_eq!(maps.sun("default").unwrap().vis_len_scale, 5000);
        assert_eq!(maps.sun("zero").unwrap().vis_len_scale, 5000);
    }
}
