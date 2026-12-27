use std::path::PathBuf;

mod features;

fn game_bindings() -> Vec<&'static str> {
    let mut bindings = Vec::new();
    if cfg!(feature = "pal4") {
        bindings.push("openpal4");
        bindings.push("pal4_debug");
    }
    if cfg!(feature = "pal5-runtime") {
        bindings.push("openpal5");
    }
    if cfg!(feature = "swd5-runtime") {
        bindings.push("openswd5");
    }
    bindings
}

fn main() {
    features::enable_features();
    if cfg!(feature = "pal3-runtime") {
        generate_comdef("openpal3.idl", "shared_openpal3_comdef.rs");
    }
    for stem in game_bindings() {
        generate_comdef(&format!("{stem}.idl"), &format!("shared_{stem}_comdef.rs"));
        #[cfg(feature = "protosept")]
        {
            generate_p7(&format!("{stem}.idl"), &format!("shared_{stem}.p7"));
            generate_script_bridge(&format!("{stem}.idl"), &format!("shared_{stem}_bridge.rs"));
        }
    }
    generate_comdef("shared_services.idl", "shared_services_comdef.rs");

    if cfg!(feature = "renderware") && radiance_shader_build::target_supports_vulkan() {
        for shader in [
            "openpal4/pal4_effect.vert",
            "openpal4/pal4_effect.frag",
            "openpal4/pal4_prop_prelit.vert",
            "openpal4/pal4_lightmap.vert",
            "openpal4/pal4_lightmap.frag",
            "openpal4/pal4_bump_reflection.vert",
            "openpal4/pal4_bump_reflection.frag",
            "openpal5/pal5_actor_lit.vert",
            "openpal5/pal5_actor_lit.frag",
            "openpal5/pal5_normal_lit.vert",
            "openpal5/pal5_normal_lit.frag",
            "openpal5/pal5_prelit_lit.vert",
            "openpal5/pal5_prelit_lit.frag",
            "openpal5/pal5_prelit_gloss.vert",
            "openpal5/pal5_prelit_gloss.frag",
        ] {
            build_vulkan_shader(shader);
        }
    }
    if cfg!(feature = "pal5-runtime") && radiance_shader_build::target_supports_vulkan() {
        let shader_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("shaders");
        radiance_shader_build::compile_vulkan_shader_variant(
            &shader_dir,
            "openpal5/pal5_actor_lit.vert",
            &out_path("pal5_actor_lit_weighted.vert.spv"),
            &[],
            &["PAL5_WEIGHTED_SKIN=1"],
        );
    }
    if cfg!(feature = "pal4") && radiance_shader_build::target_supports_vulkan() {
        build_vulkan_shader("openpal4/pal4_environment.vert");
        build_vulkan_shader("openpal4/pal4_environment.frag");
        build_vulkan_shader("openpal4/pal4_projected_diffuse.frag");
        build_vulkan_shader("openpal4/pal4_projected_lightmap.frag");
    }
    if cfg!(feature = "pal5-runtime") && radiance_shader_build::target_supports_vulkan() {
        for shader in [
            "openpal5/pal5_water.vert",
            "openpal5/pal5_water.frag",
            "openpal5/terrain_splat.vert",
            "openpal5/terrain_splat.frag",
            "openpal5/grass.vert",
            "openpal5/grass.frag",
        ] {
            build_vulkan_shader(shader);
        }
    }
    if cfg!(any(feature = "pal3-runtime", feature = "pal5-runtime"))
        && radiance_shader_build::target_supports_vulkan()
    {
        build_vulkan_shader("openpal3/pal3_quad.vert");
        build_vulkan_shader("openpal3/pal3_quad.frag");
    }
    if cfg!(feature = "pal3-runtime") && radiance_shader_build::target_supports_vulkan() {
        for shader in [
            "openpal3/pal3_actor.vert",
            "openpal3/pal3_actor.frag",
            "openpal3/pal3_geom.vert",
            "openpal3/pal3_geom.frag",
            "openpal3/pal3_lightmap.vert",
            "openpal3/pal3_lightmap.frag",
            "openpal3/pal3_prop.vert",
            "openpal3/pal3_prop.frag",
            "openpal3/pal3_particle.frag",
            "openpal3/pal3a_shadow.vert",
            "openpal3/pal3a_shadow.frag",
            "openpal3/pal3_scene_sprite.vert",
            "openpal3/pal3_scene_sprite.frag",
            "openpal3/pal3_screen.frag",
        ] {
            build_vulkan_shader(shader);
        }
    }

    #[cfg(feature = "protosept")]
    pack_script_bundle();
}

#[allow(dead_code)]
fn build_vulkan_shader(shader_name: &str) {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let shader_dir = manifest_dir.join("shaders");
    let shader_basename = std::path::Path::new(shader_name)
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    let out_file = out_path(&format!("{shader_basename}.spv"));
    radiance_shader_build::compile_vulkan_shader(&shader_dir, shader_name, &out_file, &[]);
}

fn idl_path(idl_file: &str) -> PathBuf {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    workspace_root.join("crosscom").join("idl").join(idl_file)
}

fn out_path(out_file: &str) -> PathBuf {
    PathBuf::from(std::env::var("OUT_DIR").unwrap()).join(out_file)
}

fn generate_comdef(idl_file: &str, out_file: &str) {
    let idl_path = idl_path(idl_file);
    let out_path = out_path(out_file);
    let dependencies = crosscom_ccidl::generate_to_file(&idl_path, &out_path)
        .unwrap_or_else(|err| panic!("Failed to generate {}: {}", out_file, err));

    for dependency in dependencies {
        println!("cargo:rerun-if-changed={}", dependency.display());
    }
}

#[cfg(feature = "protosept")]
fn generate_p7(idl_file: &str, out_file: &str) {
    let idl_path = idl_path(idl_file);
    let out_path = out_path(out_file);
    let dependencies = crosscom_ccidl::generate_protosept_to_file(&idl_path, &out_path)
        .unwrap_or_else(|err| panic!("Failed to generate {}: {}", out_file, err));

    for dependency in dependencies {
        println!("cargo:rerun-if-changed={}", dependency.display());
    }
}

#[cfg(feature = "protosept")]
fn generate_script_bridge(idl_file: &str, out_file: &str) {
    let idl_path = idl_path(idl_file);
    let out_path = out_path(out_file);
    let dependencies = crosscom_ccidl::generate_script_bridge_to_file(
        &idl_path,
        &out_path,
        "shared",
        "script_bridges",
    )
    .unwrap_or_else(|err| panic!("Failed to generate bridge {}: {}", out_file, err));

    for dependency in dependencies {
        println!("cargo:rerun-if-changed={}", dependency.display());
    }
}

#[cfg(feature = "protosept")]
fn pack_script_bundle() {
    let out = out_path("shared_scripts.ypk");
    let extras: Vec<_> = game_bindings()
        .iter()
        .map(|stem| (out_path(&format!("shared_{stem}.p7")), format!("{stem}.p7")))
        .collect();
    let extra_files: Vec<_> = extras
        .iter()
        .map(|(path, virtual_entry)| script_package::ExtraFile {
            source_path: path,
            virtual_entry,
        })
        .collect();

    script_package::pack(
        &script_package::PackInput {
            scripts_dir: None,
            extra_files: &extra_files,
        },
        &out,
    )
    .unwrap_or_else(|err| panic!("Failed to pack shared scripts: {err}"));
}
