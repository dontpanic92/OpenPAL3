use std::{cell::OnceCell, rc::Rc, sync::LazyLock};

use anyhow::{Context, Result, ensure};
use common::store_ext::StoreExt2;
use radiance::rendering::{CustomFullscreenEffect, FullscreenSource};
use regex::Regex;

const STOCK_FX: [(i32, &str, &str); 3] = [
    (2, "openpal4.cg.invert", "InvertScreen/Invert.fx"),
    (10, "openpal4.cg.blur", "BlurScreen/Blur.fx"),
    (12, "openpal4.cg.old_tv", "OldTVScreen/OldTV.fx"),
];

pub(super) struct Shaders {
    vfs: Rc<mini_fs::MiniFs>,
    entries: [OnceCell<Option<Rc<[u8]>>>; STOCK_FX.len()],
}

impl Shaders {
    pub(super) fn new(vfs: Rc<mini_fs::MiniFs>) -> Self {
        Self {
            vfs,
            entries: Default::default(),
        }
    }

    pub(super) fn effect(&self, key: i32) -> Option<CustomFullscreenEffect> {
        let (index, &(_, id, file)) = STOCK_FX
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.0 == key)?;
        let binary = self.entries[index]
            .get_or_init(|| match compile(&self.vfs, file) {
                Ok(binary) => Some(binary),
                Err(error) => {
                    log::warn!("PAL4 CG {id} not enabled: {error:#}");
                    None
                }
            })
            .as_ref()?;
        Some(CustomFullscreenEffect {
            id,
            source: if cfg!(vitagl) {
                FullscreenSource::VitaCg {
                    fragment: binary.clone(),
                    auxiliary: None,
                }
            } else {
                FullscreenSource::OwnedShader(binary.clone())
            },
            push_constants: [0; 4],
            push_constant_bytes: 0,
            capture_ui: true,
        })
    }
}

fn compile(vfs: &mini_fs::MiniFs, file: &str) -> Result<Rc<[u8]>> {
    let path = format!("/gamedata/2d/ScreenEffect/{file}");
    let bytes = vfs
        .read_to_end(&path)
        .with_context(|| format!("read {path}"))?;
    let source = std::str::from_utf8(&bytes).with_context(|| format!("decode {path}"))?;
    #[cfg(vitagl)]
    {
        let cg = translate_vita(source).with_context(|| format!("translate {path}"))?;
        Ok(Rc::from(cg.into_bytes()))
    }
    #[cfg(not(vitagl))]
    compile_source(source, &path)
}

#[cfg(not(vitagl))]
fn compile_source(source: &str, path: &str) -> Result<Rc<[u8]>> {
    let hlsl = translate(source).with_context(|| format!("translate {path}"))?;
    let compiler = shaderc::Compiler::new()?;
    let mut options = shaderc::CompileOptions::new()?;
    options.set_source_language(shaderc::SourceLanguage::HLSL);
    options.set_auto_combined_image_sampler(true);
    let spirv = compiler
        .compile_into_spirv(
            &hlsl,
            shaderc::ShaderKind::Fragment,
            path,
            "main",
            Some(&options),
        )
        .with_context(|| format!("compile {path}"))?;
    Ok(Rc::from(spirv.as_binary_u8()))
}

#[cfg(not(vitagl))]
fn translate(source: &str) -> Result<String> {
    let (uv, body) = translate_body(source, "Scene.Sample(SceneSampler,")?;
    Ok(format!(
        "[[vk::binding(0, 0)]] Texture2D<float4> Scene;\n\
        SamplerState SceneSampler;\n\
        float4 main([[vk::location(0)]] float2 {uv} : TEXCOORD0) : SV_Target0 {{{body}}}",
    ))
}

#[cfg(any(test, vitagl))]
fn translate_vita(source: &str) -> Result<String> {
    let (uv, body) = translate_body(source, "sampleFrame(")?;
    Ok(format!(
        "uniform sampler2D texSampler : TEXUNIT0;\n\
        float4 sampleFrame(float2 uv) {{ return tex2D(texSampler, float2(uv.x, 1.0 - uv.y)); }}\n\
        float4 main(float2 {uv} : TEXCOORD0) {{{body}}}",
    ))
}

fn translate_body(source: &str, sample_replacement: &str) -> Result<(String, String)> {
    static COMMENTS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/|//[^\r\n]*").unwrap());
    static FX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?sx)\A\s*sampler\s+(?<sampler>[A-Za-z_]\w*)\s*:\s*register\s*\(\s*s0\s*\)\s*;",
            r"\s*float4\s+(?<function>[A-Za-z_]\w*)\s*\(\s*float2\s+(?<uv>[A-Za-z_]\w*)",
            r"\s*:\s*TEXCOORD0\s*\)\s*:\s*COLOR\s*\{(?<body>.*)\}",
            r"\s*technique\s+\w+\s*\{\s*pass\s+\w+\s*\{",
            r"\s*VertexShader\s*=\s*NULL\s*;",
            r"\s*PixelShader\s*=\s*compile\s+ps_(?:1_1|2_0)\s+(?<entry>[A-Za-z_]\w*)",
            r"\s*\(\s*\)\s*;\s*\}\s*\}\s*\z",
        ))
        .unwrap()
    });
    static UNSUPPORTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"#|\b(?:technique|pass|register|cbuffer|sampler|SamplerState|Texture2D)\b")
            .unwrap()
    });
    static FLAT_PAIRS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)(?<decl>\bfloat2\s+\w+\s*\[\s*12\s*\]\s*=\s*)\{(?<values>[^{}]*)\}")
            .unwrap()
    });

    let source = COMMENTS.replace_all(source, " ");
    let fx = FX
        .captures(&source)
        .context("expected a single pixel-only FX pass at s0")?;
    ensure!(
        fx["function"] == fx["entry"],
        "pass entry does not match its pixel shader"
    );
    let original = &fx["body"];
    ensure!(
        !UNSUPPORTED.is_match(original),
        "unsupported FX declaration or directive"
    );
    let sample = Regex::new(&format!(r"\btex2D\s*\(\s*{}\s*,", &fx["sampler"]))?;
    let mut body = sample
        .replace_all(original, sample_replacement)
        .into_owned();
    ensure!(
        body != original,
        "pixel shader does not sample its s0 input"
    );
    if let Some(array) = FLAT_PAIRS.captures(&body) {
        let values: Vec<_> = array["values"]
            .trim()
            .trim_end_matches(',')
            .split(',')
            .map(str::trim)
            .collect();
        ensure!(
            values.len() == 24
                && values
                    .iter()
                    .all(|s| s.parse::<f32>().is_ok_and(f32::is_finite)),
            "expected twelve numeric float2 pairs"
        );
        let pairs = values
            .chunks_exact(2)
            .map(|pair| format!("float2({}, {})", pair[0], pair[1]))
            .collect::<Vec<_>>()
            .join(", ");
        let replacement = format!("{}{{{pairs}}}", &array["decl"]);
        let range = array.get(0).unwrap().range();
        body.replace_range(range, &replacement);
    }
    Ok((fx["uv"].into(), body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stock_shaders() -> Shaders {
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let archive = packfs::cpk::CpkFs::new(root.join("gamedata/2d.cpk")).unwrap();
        Shaders::new(Rc::new(
            mini_fs::MiniFs::new(false).mount("/gamedata/2d", archive),
        ))
    }

    #[cfg(not(vitagl))]
    #[test]
    fn unsupported_fx_passes_are_rejected() {
        let source = r"
            sampler RT: register(s0);
            float4 shade(float2 uv : TEXCOORD0) : COLOR { return tex2D(RT, uv); }
            technique fx { pass p { VertexShader = NULL; PixelShader = compile ps_2_0 shade(); } }
        ";
        assert!(compile_source(source, "fixture.fx").is_ok());
        for (old, new) in [
            ("s0", "s1"),
            ("NULL", "compile vs_2_0 vertex()"),
            ("ps_2_0 shade", "ps_2_0 another"),
            ("} }", "} pass second {} }"),
            ("return", "#include \"external.hlsl\"\nreturn"),
        ] {
            assert!(translate(&source.replace(old, new)).is_err(), "{new}");
        }
    }

    #[test]
    fn vita_fx_keeps_effect_coordinates_and_flips_only_texture_samples() {
        let source = r"
            sampler RT: register(s0);
            float4 shade(float2 uv : TEXCOORD0) : COLOR {
                return tex2D(RT, uv + float2(0.0, 0.1)) * uv.y;
            }
            technique fx { pass p { VertexShader = NULL; PixelShader = compile ps_2_0 shade(); } }
        ";
        let native = translate_vita(source).unwrap();
        assert!(native.contains("tex2D(texSampler, float2(uv.x, 1.0 - uv.y))"));
        assert!(native.contains("sampleFrame( uv + float2(0.0, 0.1)) * uv.y"));
        assert!(translate_vita(&source.replace("s0", "s1")).is_err());
    }

    #[cfg(not(vitagl))]
    #[test]
    #[ignore = "requires PAL4_ASSET_ROOT pointing at original PAL4 assets"]
    fn stock_fx_compile_from_the_retail_archive() {
        let shaders = stock_shaders();
        for (key, _, file) in STOCK_FX {
            let effect = shaders
                .effect(key)
                .unwrap_or_else(|| panic!("failed to prepare {file}"));
            assert_eq!(
                &effect.source.shader_bytes().unwrap()[..4],
                &[0x03, 0x02, 0x23, 0x07]
            );
            assert!(effect.capture_ui);
        }
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original PAL4 assets and Vulkan"]
    fn stock_fx_gpu_samples_the_authored_shaders() {
        let shaders = stock_shaders();
        let mut renderer = radiance::rendering::HeadlessSceneRenderer::try_new(256, 16)
            .expect("Vulkan device required");
        let red_blue = [[1., 0., 0., 1.], [0., 0., 1., 1.]];
        for (key, positions, expected) in [
            (2, [64, 192], [[0, 255, 255, 255], [255, 255, 0, 255]]),
            (10, [127, 128], [[145, 0, 110, 255], [111, 0, 144, 255]]),
            (12, [64, 192], [[155, 86, 43, 255], [86, 48, 24, 255]]),
        ] {
            let pixels =
                renderer.render_fullscreen_split_rgba(shaders.effect(key).unwrap(), red_blue);
            for (x, expected) in positions.into_iter().zip(expected) {
                let index = (8 * 256 + x) * 4;
                let actual = &pixels[index..index + 4];
                assert!(
                    actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1),
                    "CG key {key}, x={x}: expected {expected:?}, got {actual:?}"
                );
            }
        }
    }
}
