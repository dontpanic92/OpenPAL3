pub use editor_core::pal3::{Pal3Animation, Pal3ModelFormat, Pal3Preview};

#[cfg(test)]
pub(crate) mod tests {
    use crate::{
        asset_documents::{ExportFormat, export_asset},
        game_library::GameSession,
    };
    use anyhow::{Context, Result};
    use std::path::Path;

    pub(crate) const RETAIL_MODELS: [(&str, [&str; 3]); 2] = [
        (
            "YAOBOW_TEST_PAL3",
            [
                "/basedata/basedata/ROLE/101/c01.mv3",
                "/scene/m01/2/2.pol",
                "/scene/m01/1/1.cvd",
            ],
        ),
        (
            "YAOBOW_TEST_PAL3A",
            [
                "/basedata/basedata/ROLE/101/c01.mv3",
                "/scene/m01/2/2.pol",
                "/scene/m01/1/1.cvd",
            ],
        ),
    ];

    #[test]
    #[ignore = "requires local PAL3/PAL3A installations"]
    fn pal3_glb_exports_have_geometry_textures_and_playable_animation_channels() -> Result<()> {
        let out = tempfile::tempdir()?;
        for (fixture, paths) in RETAIL_MODELS {
            let root = std::env::var_os(fixture).with_context(|| format!("set {fixture}"))?;
            let (game, vfs) = GameSession::open(Path::new(&root))?;
            for (index, path) in paths.into_iter().enumerate() {
                let Some(format @ ExportFormat::Glb) =
                    ExportFormat::converted(game.installation.title, path)
                else {
                    anyhow::bail!("GLB conversion missing for {fixture} {path}");
                };
                let output = out.path().join(format!("{fixture}-{index}.glb"));
                export_asset(&vfs, game.installation.title, path, &output, &[], format)
                    .with_context(|| format!("export {fixture} {path}"))?;
                let bytes = std::fs::read(output)?;
                assert_eq!(&bytes[..8], b"glTF\x02\0\0\0");
                let json_end = 20 + u32::from_le_bytes(bytes[12..16].try_into()?) as usize;
                let json: serde_json::Value = serde_json::from_slice(&bytes[20..json_end])?;
                assert!(
                    json["meshes"][0]["primitives"][0]["indices"].is_u64(),
                    "{fixture} {path}"
                );
                assert!(
                    json["images"][0]["bufferView"].is_u64(),
                    "{fixture} {path} exported no embedded texture"
                );
                if path.ends_with(".pol") {
                    assert!(json["animations"].is_null(), "{fixture} {path}");
                    continue;
                }
                let animation = &json["animations"][0];
                let channels = animation["channels"]
                    .as_array()
                    .context("expected animation channels")?;
                let weights = channels
                    .iter()
                    .find(|channel| channel["target"]["path"] == "weights")
                    .with_context(|| format!("missing morph weights for {fixture} {path}"))?;
                let at = |index: &serde_json::Value| index.as_u64().unwrap() as usize;
                let node = &json["nodes"][at(&weights["target"]["node"])];
                let mesh = &json["meshes"][at(&node["mesh"])];
                let targets = mesh["primitives"][0]["targets"]
                    .as_array()
                    .context("expected morph targets")?
                    .len();
                let sampler = &animation["samplers"][at(&weights["sampler"])];
                let input = &json["accessors"][at(&sampler["input"])];
                let output = &json["accessors"][at(&sampler["output"])];
                assert_eq!(at(&output["count"]), at(&input["count"]) * targets);
                let view = &json["bufferViews"][at(&input["bufferView"])];
                let start = json_end
                    + 8
                    + view["byteOffset"].as_u64().unwrap_or(0) as usize
                    + input["byteOffset"].as_u64().unwrap_or(0) as usize;
                let count = at(&input["count"]);
                let times: Vec<_> = bytes[start..start + count * 4]
                    .chunks_exact(4)
                    .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()))
                    .collect();
                assert!(
                    times.len() > 1
                        && times[0] >= 0.
                        && times.windows(2).all(|pair| pair[0] < pair[1]),
                    "{fixture} {path}: {times:?}"
                );
            }
        }
        Ok(())
    }
}
