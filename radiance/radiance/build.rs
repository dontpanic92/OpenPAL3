use std::path::PathBuf;

mod features;

fn main() {
    features::enable_features();
    generate_comdef("radiance.idl", "radiance_comdef.rs");

    if radiance_shader_build::target_supports_vulkan() {
        build_vulkan_shader("ui_additive.vert");
        build_vulkan_shader("ui_additive.frag");
        build_vulkan_shader("simple_triangle.vert");
        build_vulkan_shader("simple_triangle.frag");
        build_vulkan_shader("lightmap_texture.vert");
        build_vulkan_shader("lightmap_texture.frag");
        build_vulkan_shader("dual_uv.vert");
        build_vulkan_shader("dual_uv.frag");
        build_vulkan_shader("gradient_y.vert");
        build_vulkan_shader("gradient_y.frag");
        build_vulkan_shader("actor_lit.vert");
        build_vulkan_shader("actor_lit.frag");
        build_vulkan_shader("pal5_normal_lit.vert");
        build_vulkan_shader("pal5_normal_lit.frag");
        build_vulkan_shader("pal5_water.vert");
        build_vulkan_shader("pal5_water.frag");
        build_vulkan_shader("terrain_splat.vert");
        build_vulkan_shader("terrain_splat.frag");
        build_vulkan_shader("grass.vert");
        build_vulkan_shader("grass.frag");
        build_vulkan_shader("shadow_depth.vert");
        build_vulkan_shader("shadow_depth_cutout.vert");
        build_vulkan_shader("shadow_depth_cutout.frag");
        build_vulkan_shader("bloom.vert");
        build_vulkan_shader("light_scatter.frag");
        build_vulkan_shader("bloom_bright.frag");
        build_vulkan_shader("bloom_blur.frag");
        build_vulkan_shader("bloom_composite.frag");
        build_vulkan_shader("pal3_screen.frag");
        build_vulkan_shader("openpal3/pal3_actor.vert");
        build_vulkan_shader("openpal3/pal3_actor.frag");
        build_vulkan_shader("openpal3/pal3_geom.vert");
        build_vulkan_shader("openpal3/pal3_geom.frag");
        build_vulkan_shader("openpal3/pal3_lightmap.vert");
        build_vulkan_shader("openpal3/pal3_lightmap.frag");
        build_vulkan_shader("openpal3/pal3_prop.vert");
        build_vulkan_shader("openpal3/pal3_prop.frag");
        build_vulkan_shader("openpal3/pal3_quad.vert");
        build_vulkan_shader("openpal3/pal3_quad.frag");
        build_vulkan_shader("openpal3/pal3_particle.frag");
        build_vulkan_shader("pal5_prelit_lit.vert");
        build_vulkan_shader("pal5_prelit_lit.frag");
        build_vulkan_shader("pal5_prelit_gloss.vert");
        build_vulkan_shader("pal5_prelit_gloss.frag");
    }
}

fn generate_comdef(idl_file: &str, out_file: &str) {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let idl_path = workspace_root.join("crosscom").join("idl").join(idl_file);
    let out_path = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join(out_file);
    let dependencies = crosscom_ccidl::generate_to_file(&idl_path, &out_path)
        .unwrap_or_else(|err| panic!("Failed to generate {}: {}", out_file, err));

    for dependency in dependencies {
        println!("cargo:rerun-if-changed={}", dependency.display());
    }
}

#[allow(dead_code)]
fn build_vulkan_shader(shader_name: &str) {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let shader_dir = manifest_dir.join("src/rendering/vulkan/shaders");
    let shader_basename = std::path::Path::new(shader_name)
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    let out_path = out_dir.join(format!("{shader_basename}.spv"));
    radiance_shader_build::compile_vulkan_shader(&shader_dir, shader_name, &out_path, &[]);
}
