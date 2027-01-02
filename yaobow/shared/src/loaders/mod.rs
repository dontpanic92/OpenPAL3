#[cfg(any(feature = "pal4", feature = "pal5-runtime", feature = "swd5-runtime"))]
use common::store_ext::StoreExt2;
use mini_fs::MiniFs;
#[cfg(feature = "pal5-runtime")]
use std::ffi::OsStr;
#[cfg(any(feature = "pal4", feature = "pal5-runtime", feature = "swd5-runtime"))]
use std::io::Read;
use std::path::Path;
#[cfg(any(feature = "pal5-runtime", feature = "swd5-runtime"))]
use std::path::PathBuf;

#[cfg(feature = "renderware")]
pub mod anm;
#[cfg(feature = "renderware")]
pub mod bsp;
#[cfg(feature = "cegui")]
pub mod cegui;
#[cfg(feature = "renderware")]
pub mod dff;
#[cfg(feature = "renderware")]
pub mod foliage_billboard;
#[cfg(feature = "pal4")]
pub mod smp;
#[cfg(any(feature = "pal4", feature = "pal5-runtime", feature = "swd5-runtime"))]
pub mod uv_anim;
pub mod video_handle;

pub trait TextureResolver: Send + Sync {
    fn uses_pal4_dds_reader(&self) -> bool {
        false
    }

    fn uses_swd_material_rules(&self) -> bool {
        false
    }

    /// Name visible to asset-side lookups, excluding any renderer cache namespace.
    fn source_texture_name<'a>(&'a self, texture_name: &'a str) -> &'a str {
        texture_name
    }

    fn sampler_override(&self, _texture_name: &str) -> Option<radiance::rendering::SamplerDef> {
        None
    }

    fn resolve_texture(
        &self,
        vfs: &MiniFs,
        model_path: &Path,
        texture_name: &str,
    ) -> Option<Vec<u8>>;

    fn decode_texture(&self, data: Vec<u8>) -> Option<image::RgbaImage> {
        radiance::rendering::decode_texture_data(Some(data))
    }
}

/// A leaf / sprite card resolved from PAL5's `Config/uvlist.tb` for a model's
/// `[W]/[w]{t<id>}` foliage quad: the atlas texture (relative to the `Texture`
/// root, backslash-separated as shipped — e.g. `BuildingP5\zhiwu\tree_yinxingqiu`)
/// and the atlas-space UV rectangle `(u0, u1, v0, v1)` to map onto the quad.
#[derive(Debug, Clone)]
pub struct FoliageCard {
    pub atlas: String,
    pub uv: [f32; 4],
}

/// Resolves a PAL5 `{t<id>}` foliage-card id to its [`FoliageCard`]. PAL5 ships
/// many tree-leaf quads with no texture and no UVs in the model; the engine
/// supplies both at load time from `uvlist.tb`, keyed by the `{t<id>}` tag. See
/// `generated/pal5_leaf_re.md`.
pub trait FoliageResolver: Send + Sync {
    fn resolve_card(&self, id: u32) -> Option<FoliageCard>;
}

#[cfg(feature = "pal4")]
pub struct Pal4TextureResolver;

// The native resource provider writes RenderWare filter mode 2 (0x667a5b).
#[cfg(feature = "pal4")]
pub(crate) const PAL4_RESOURCE_TEXTURE_SAMPLER: radiance::rendering::SamplerDef =
    radiance::rendering::SamplerDef {
        mipmap_mode: radiance::rendering::MipmapMode::Disabled,
        anisotropy: false,
        ..radiance::rendering::SamplerDef::DEFAULT
    };

#[cfg(feature = "pal4")]
impl TextureResolver for Pal4TextureResolver {
    fn resolve_texture(
        &self,
        vfs: &MiniFs,
        model_path: &Path,
        texture_name: &str,
    ) -> Option<Vec<u8>> {
        let tex_path = model_path
            .parent()
            .unwrap()
            .join(texture_name.to_string() + ".dds");

        let mut data = vec![];
        let _ = vfs
            .open_with_fallback(&tex_path, &["png"])
            .ok()?
            .read_to_end(&mut data)
            .ok()?;

        Some(data)
    }
}

#[cfg(feature = "pal5-runtime")]
pub struct Pal5TextureResolver;
#[cfg(feature = "pal5-runtime")]
impl TextureResolver for Pal5TextureResolver {
    fn resolve_texture(
        &self,
        vfs: &MiniFs,
        model_path: &Path,
        texture_name: &str,
    ) -> Option<Vec<u8>> {
        read_pal5_texture(vfs, &pal5_texture_candidates(model_path, texture_name))
    }
}

#[cfg(feature = "pal5-runtime")]
pub(crate) struct Pal5RoleTextureResolver<'a>(pub &'a str);

#[cfg(feature = "pal5-runtime")]
impl TextureResolver for Pal5RoleTextureResolver<'_> {
    fn resolve_texture(
        &self,
        vfs: &MiniFs,
        model_path: &Path,
        texture_name: &str,
    ) -> Option<Vec<u8>> {
        read_pal5_texture(
            vfs,
            &pal5_role_texture_candidates(model_path, texture_name, self.0),
        )
    }
}

#[cfg(feature = "pal5-runtime")]
fn read_pal5_texture(vfs: &MiniFs, candidates: &[PathBuf]) -> Option<Vec<u8>> {
    let mut data = vec![];
    vfs.try_open_files(candidates)
        .ok()?
        .read_to_end(&mut data)
        .ok()?;
    Some(data)
}

#[cfg(feature = "pal5-runtime")]
fn pal5_role_texture_candidates(
    model_path: &Path,
    texture_name: &str,
    folder: &str,
) -> Vec<PathBuf> {
    let mut paths = pal5_texture_candidates(model_path, texture_name);
    if !texture_name.contains(['\\', '/']) {
        let folder = folder.replace('\\', "/");
        let folder = Path::new(&folder);
        if !folder.as_os_str().is_empty()
            && folder
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            let path = Path::new("/Texture")
                .join(folder)
                .join(format!("{texture_name}.dds"));
            if !paths.contains(&path) {
                paths.insert(1, path);
            }
        }
    }
    paths
}

/// Builds the ordered list of VFS paths to probe for a PAL5 texture
/// referenced by `texture_name` from a DFF at `model_path`.
///
/// PAL5's `role_*.bin` ships asset `file_path` entries with Windows
/// backslash separators (e.g. `BuildingP5\jianzhu\foo.dff`), so the
/// `model_path` we receive here is typically of the form
/// `/Model/BuildingP5\jianzhu\foo.dff` — a mix of `/` and `\` that
/// breaks `Path::parent()` / `.iter()` / `.file_name()` on Unix (where
/// `\` is a literal character, not a separator). Models still load
/// because `packfs::pkg::pkg_archive::open` re-normalises `/` → `\`
/// before lookup, but the texture resolver does its own path math and
/// must canonicalise first.
///
/// The helper:
/// 1. Normalises every `\` in `model_path` to `/`, giving a clean
///    POSIX `PathBuf` for the subsequent operations.
/// 2. Short-circuits on the `jiemian*.dff` title-scene models to
///    `/Texture/load/xianjianwu/<name>.dds`.
/// 3. Otherwise strips the leading `/Model` segment (`iter().skip(2)`
///    drops the root `/` and the `Model` component) and re-roots the
///    rest under `/Texture`, appending `<name>.dds`.
/// 4. For `jianzhu` models adds two sibling-directory fallbacks
///    (`ZhuangShi/` and `jianzhu/ssd/`) that real PAL5 building
///    assets occasionally reach across.
/// 5. For actor models adds the matching `ArmsP5` equipment directory;
///    Tangyurou additionally uses `ArmsP5/tangyurou` from the
///    `NpcP5/tangyoyo` model.
///
/// Pkg lookups are slash-agnostic (`pkg_archive::open` re-normalises
/// `/` → `\`), so the returned forward-slash paths work uniformly
/// against both `LocalFs` and `PkgFs` mounts.
#[cfg(feature = "pal5-runtime")]
fn pal5_texture_candidates(model_path: &Path, texture_name: &str) -> Vec<PathBuf> {
    // Foliage cards (`uvlist.tb`) reference their atlas by a full
    // `Texture`-root-relative path (e.g. `BuildingP5\zhiwu\tree_yinxingqiu`)
    // rather than a bare RW texture name. Detect that by the presence of a
    // path separator and resolve straight under `/Texture`. Ordinary RW
    // material textures are bare identifiers, so this never affects them.
    if texture_name.contains('\\') || texture_name.contains('/') {
        let norm = texture_name.replace('\\', "/");
        return vec![PathBuf::from(format!("/Texture/{}.dds", norm))];
    }

    let normalised = PathBuf::from(model_path.to_string_lossy().replace('\\', "/"));

    if matches!(
        normalised.file_name().and_then(OsStr::to_str),
        Some("jiemian.dff" | "jiemianyun.dff" | "jiemiantexiao.dff" | "jiemianxiangji.dff")
    ) {
        let mut candidates = vec![PathBuf::from(format!(
            "/Texture/load/xianjianwu/{}.dds",
            texture_name
        ))];
        if normalised.file_name() == Some(OsStr::new("jiemiantexiao.dff")) {
            candidates.push(PathBuf::from(format!(
                "/Texture/Effect/Environment/{texture_name}.dds"
            )));
        }
        return candidates;
    }

    let mut paths = vec![];

    let relative_path: PathBuf = normalised
        .parent()
        .unwrap_or_else(|| Path::new("/"))
        .iter()
        .skip(2)
        .collect();
    let tex_path = PathBuf::from("/Texture")
        .join(relative_path)
        .join(texture_name.to_string() + ".dds");

    paths.push(tex_path.clone());

    if normalised
        .to_str()
        .map(|s| s.contains("NpcP5/"))
        .unwrap_or(false)
    {
        if let Some(character_folder) = normalised.parent().and_then(Path::file_name) {
            paths.push(
                PathBuf::from("/Texture/ArmsP5")
                    .join(character_folder)
                    .join(texture_name.to_string() + ".dds"),
            );
            let folder_str = character_folder.to_string_lossy();
            let base_folder = folder_str.trim_end_matches(|c: char| c.is_ascii_digit());
            if !base_folder.is_empty() && base_folder != folder_str {
                paths.push(
                    PathBuf::from("/Texture/NpcP5")
                        .join(base_folder)
                        .join(texture_name.to_string() + ".dds"),
                );
                paths.push(
                    PathBuf::from("/Texture/ArmsP5")
                        .join(base_folder)
                        .join(texture_name.to_string() + ".dds"),
                );
            }
        }
        if normalised
            .to_str()
            .map(|s| s.contains("NpcP5/tangyoyo/"))
            .unwrap_or(false)
        {
            paths.push(PathBuf::from(format!(
                "/Texture/ArmsP5/tangyurou/{texture_name}.dds"
            )));
        }
    }

    if normalised
        .to_str()
        .map(|s| s.contains("MonsterP5/boss/morongfuren/"))
        .unwrap_or(false)
    {
        paths.push(PathBuf::from(format!(
            "/Texture/MonsterP5/boss/murongfuren/{texture_name}.dds"
        )));
    }

    if normalised
        .to_str()
        .map(|s| s.contains("jianzhu"))
        .unwrap_or(false)
    {
        if let Some(building_path) = tex_path.parent().and_then(Path::parent) {
            paths.push(
                building_path
                    .join("ZhuangShi")
                    .join(texture_name.to_string() + ".dds"),
            );
            paths.push(
                building_path
                    .join("jianzhu")
                    .join("ssd")
                    .join(texture_name.to_string() + ".dds"),
            );
            paths.push(
                building_path
                    .join("yingdi")
                    .join(texture_name.to_string() + ".dds"),
            );
        }
    }

    paths
}

#[cfg(feature = "swd5-runtime")]
pub struct Swd5TextureResolver;
#[cfg(feature = "swd5-runtime")]
impl TextureResolver for Swd5TextureResolver {
    fn uses_swd_material_rules(&self) -> bool {
        true
    }

    fn resolve_texture(&self, vfs: &MiniFs, _: &Path, texture_name: &str) -> Option<Vec<u8>> {
        let tex_path = PathBuf::from("/Texture/texture").join(texture_name.to_string() + ".png");

        let mut data = vec![];
        let _ = vfs
            .open_with_fallback(&tex_path, &["dds"])
            .ok()?
            .read_to_end(&mut data)
            .ok()?;

        Some(data)
    }

    fn decode_texture(&self, data: Vec<u8>) -> Option<image::RgbaImage> {
        if let Ok((width, height, pixels)) = swd_imd_rgba(&data, u32::MAX) {
            return image::RgbaImage::from_raw(width, height, pixels.to_vec());
        }
        radiance::rendering::decode_texture_data(Some(data))
    }
}

/// Interpret the RGBA payload exposed by IMD stores as a `.png` member.
pub fn swd_imd_rgba(data: &[u8], max_dimension: u32) -> anyhow::Result<(u32, u32, &[u8])> {
    let Some((header, pixels)) = data.split_first_chunk::<8>() else {
        anyhow::bail!("missing IMD texture dimensions");
    };
    let [width, height] = header.as_chunks::<4>().0 else {
        unreachable!("IMD header contains exactly two dimensions");
    };
    let (width, height) = (u32::from_le_bytes(*width), u32::from_le_bytes(*height));
    anyhow::ensure!(
        (1..=max_dimension).contains(&width) && (1..=max_dimension).contains(&height),
        "invalid IMD texture dimensions: {width} x {height}"
    );
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|count| count.checked_mul(4));
    anyhow::ensure!(
        expected == Some(pixels.len()),
        "IMD texture pixel data does not match {width} x {height} RGBA"
    );
    Ok((width, height, pixels))
}

#[cfg(all(test, feature = "swd5-runtime"))]
mod swd_texture_tests {
    use super::{Swd5TextureResolver, TextureResolver};

    #[test]
    fn decodes_imd_rgba_with_alpha() {
        let texture = vec![2, 0, 0, 0, 1, 0, 0, 0, 10, 20, 30, 0, 40, 50, 60, 127];
        let image = Swd5TextureResolver.decode_texture(texture).unwrap();
        assert_eq!(image.dimensions(), (2, 1));
        assert_eq!(image.as_raw(), &[10, 20, 30, 0, 40, 50, 60, 127]);
    }
}

#[cfg(all(test, feature = "pal5-runtime"))]
mod pal5_texture_tests {
    use super::{pal5_role_texture_candidates, pal5_texture_candidates};
    use std::path::{Path, PathBuf};

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn backslash_model_path_resolves_under_building() {
        // role.bin stores `BuildingP5\jianzhu\jz_*.dff`; the resolver
        // must reach `/Texture/BuildingP5/jianzhu/<name>.dds` and the
        // two jianzhu fallbacks under `/Texture/BuildingP5/`.
        let got = pal5_texture_candidates(
            Path::new("/Model/BuildingP5\\jianzhu\\jz_shanzhaiqiang_A.dff"),
            "jz_szmu_D",
        );
        assert_eq!(
            got,
            vec![
                p("/Texture/BuildingP5/jianzhu/jz_szmu_D.dds"),
                p("/Texture/BuildingP5/ZhuangShi/jz_szmu_D.dds"),
                p("/Texture/BuildingP5/jianzhu/ssd/jz_szmu_D.dds"),
                p("/Texture/BuildingP5/yingdi/jz_szmu_D.dds"),
            ],
            "backslash separators must produce the same candidates as forward slashes"
        );
    }

    #[test]
    fn forward_slash_model_path_matches_backslash_output() {
        let got = pal5_texture_candidates(
            Path::new("/Model/BuildingP5/jianzhu/jz_shanzhaiqiang_A.dff"),
            "jz_szmu_D",
        );
        assert_eq!(
            got,
            vec![
                p("/Texture/BuildingP5/jianzhu/jz_szmu_D.dds"),
                p("/Texture/BuildingP5/ZhuangShi/jz_szmu_D.dds"),
                p("/Texture/BuildingP5/jianzhu/ssd/jz_szmu_D.dds"),
                p("/Texture/BuildingP5/yingdi/jz_szmu_D.dds"),
            ],
            "forward-slash paths must produce the canonical candidate list"
        );
    }

    #[test]
    fn morongfuren_boss_resolves_murongfuren_textures() {
        let got = pal5_texture_candidates(
            Path::new("/Model/MonsterP5/boss/morongfuren/murongfuren.dff"),
            "murongfuren_p5",
        );
        assert_eq!(
            got,
            vec![
                p("/Texture/MonsterP5/boss/morongfuren/murongfuren_p5.dds"),
                p("/Texture/MonsterP5/boss/murongfuren/murongfuren_p5.dds"),
            ]
        );
    }

    #[test]
    fn non_jianzhu_model_skips_fallbacks() {
        // `zhiwu/zw_*.dff` has only the primary `/Texture/<rel>/<name>.dds`
        // candidate — no `ZhuangShi` / `ssd` fallbacks.
        let got = pal5_texture_candidates(
            Path::new("/Model/BuildingP5\\zhiwu\\zw_shulin_07.dff"),
            "zw_shugan02",
        );
        assert_eq!(got, vec![p("/Texture/BuildingP5/zhiwu/zw_shugan02.dds")]);
    }

    #[test]
    fn character_model_resolves_equipment_texture_sibling() {
        assert_eq!(
            pal5_texture_candidates(Path::new("/Model/NpcP5/JYF/JYF.dff"), "TJp5_d",),
            vec![
                p("/Texture/NpcP5/JYF/TJp5_d.dds"),
                p("/Texture/ArmsP5/JYF/TJp5_d.dds"),
            ]
        );
        assert_eq!(
            pal5_texture_candidates(Path::new("/Model/NpcP5/tangyoyo/tangyurou.dff"), "yyp5_n",),
            vec![
                p("/Texture/NpcP5/tangyoyo/yyp5_n.dds"),
                p("/Texture/ArmsP5/tangyoyo/yyp5_n.dds"),
                p("/Texture/ArmsP5/tangyurou/yyp5_n.dds"),
            ]
        );
    }

    #[test]
    fn jiemian_dff_uses_xianjianwu_short_circuit() {
        // The UI front-end model maps to `/Texture/load/xianjianwu/`
        // regardless of where the `jiemian.dff` lives.
        let backslash =
            pal5_texture_candidates(Path::new("/Model/UI\\frontend\\jiemian.dff"), "title_logo");
        let forward =
            pal5_texture_candidates(Path::new("/Model/UI/frontend/jiemian.dff"), "title_logo");
        let expected = vec![p("/Texture/load/xianjianwu/title_logo.dds")];
        assert_eq!(backslash, expected);
        assert_eq!(forward, expected);
        assert_eq!(
            pal5_texture_candidates(Path::new("/Model/load/jiemianyun.dff"), "EXM_yunhai01"),
            vec![p("/Texture/load/xianjianwu/EXM_yunhai01.dds")]
        );
    }

    #[test]
    fn foliage_atlas_path_resolves_under_texture_root() {
        // A `uvlist.tb` leaf-card atlas is a full Texture-root-relative path
        // (contains separators), so it resolves directly under `/Texture`,
        // independent of the model's directory.
        let got = pal5_texture_candidates(
            Path::new("/Model/BuildingP5\\zhiwu\\zw_shulin_07.dff"),
            "BuildingP5\\zhiwu\\tree_yinxingqiu",
        );
        assert_eq!(
            got,
            vec![p("/Texture/BuildingP5/zhiwu/tree_yinxingqiu.dds")]
        );
    }

    #[test]
    fn pal5_numbered_npc_variant_falls_back_to_base_npc_and_arms_folders() {
        let model = Path::new("/Model/NpcP5/linweiyang3/linweiyang3.dff");
        let body = pal5_texture_candidates(model, "linweiyang");
        assert!(body.contains(&p("/Texture/NpcP5/linweiyang/linweiyang.dds")));
        let weapon = pal5_texture_candidates(model, "changlijian");
        assert!(weapon.contains(&p("/Texture/ArmsP5/linweiyang/changlijian.dds")));
    }

    #[test]
    fn pal5_role_texture_lookup_includes_the_authored_directory() {
        let model = Path::new("/Model/Effect/LHuiling/EXW_SZ1_zhanli.dff");
        assert_eq!(
            pal5_role_texture_candidates(model, "NPC_213_D", "MonsterP5\\shanzei\\"),
            vec![
                p("/Texture/Effect/LHuiling/NPC_213_D.dds"),
                p("/Texture/MonsterP5/shanzei/NPC_213_D.dds"),
            ]
        );
        assert_eq!(
            pal5_role_texture_candidates(model, "NpcP5\\xiahou\\NPC_368_D", "MonsterP5\\shanzei\\"),
            vec![p("/Texture/NpcP5/xiahou/NPC_368_D.dds")]
        );
    }
}
