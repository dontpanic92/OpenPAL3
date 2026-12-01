use std::path::{Path, PathBuf};
use vergen::EmitBuilder;

mod features;

fn main() {
    features::enable_features();
    generate_comdef("yaobow.idl", "yaobow_comdef.rs");
    generate_triple(
        "yaobow_services.idl",
        "yaobow_services_comdef.rs",
        "yaobow_services.p7",
        "yaobow_services_bridge.rs",
    );
    let _ = EmitBuilder::builder().all_git().emit();

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    match target_os.as_str() {
        "android" => println!("cargo:rustc-link-lib=OpenSLES"),
        _ => (),
    };

    pack_script_bundle();
    compile_script_bundle();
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
    let idl = idl_path(idl_file);
    let out = out_path(out_file);
    let dependencies = crosscom_ccidl::generate_to_file(&idl, &out)
        .unwrap_or_else(|err| panic!("Failed to generate {}: {}", out_file, err));

    for dependency in dependencies {
        println!("cargo:rerun-if-changed={}", dependency.display());
    }
}

fn generate_pair(idl_file: &str, rust_out: &str, p7_out: &str) {
    generate_comdef(idl_file, rust_out);
    let idl = idl_path(idl_file);
    let out = out_path(p7_out);
    let dependencies = crosscom_ccidl::generate_protosept_to_file(&idl, &out)
        .unwrap_or_else(|err| panic!("Failed to generate {}: {}", p7_out, err));
    for dependency in dependencies {
        println!("cargo:rerun-if-changed={}", dependency.display());
    }
}

/// Like [`generate_pair`] but also emits the script bridge
/// (`*_bridge.rs`) that turns `[protosept(scriptable)]` interfaces into
/// the `register_<i>_proto` / `wrap_<i>` reverse-wrap helpers. The
/// bridge is `include!()`d under `crate::script_bridges::yaobow_services`
/// in `src/lib.rs`.
fn generate_triple(idl_file: &str, rust_out: &str, p7_out: &str, bridge_out: &str) {
    generate_pair(idl_file, rust_out, p7_out);
    let idl = idl_path(idl_file);
    let out = out_path(bridge_out);
    let dependencies =
        crosscom_ccidl::generate_script_bridge_to_file(&idl, &out, "yaobow", "script_bridges")
            .unwrap_or_else(|err| panic!("Failed to generate bridge {}: {}", bridge_out, err));
    for dependency in dependencies {
        println!("cargo:rerun-if-changed={}", dependency.display());
    }
}

/// Pack `scripts/*.p7` + the generated `yaobow_services.p7` into
/// `OUT_DIR/yaobow.ypk`. Mounted at `/yaobow/` on the dedicated
/// script `AssetManager` by `yaobow_lib::script_source::mount_scripts`.
///
/// The IDL codegen emits fully-qualified imports directly, driven by
/// each IDL's `module(protosept) X;` directive — no build-time
/// rewrite needed here.
fn pack_script_bundle() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let scripts_dir = manifest_dir.join("scripts");
    let out = out_path("yaobow.ypk");

    // Track every file under scripts/ so editing or adding a p7
    // module re-runs `pack` (without this, cargo never re-emits the
    // ypk after a script-only change and the binary keeps loading
    // the stale bundle).
    emit_rerun_if_changed_recursive(&scripts_dir);

    let services_path = out_path("yaobow_services.p7");
    let extra_files = [script_package::ExtraFile {
        source_path: services_path.as_path(),
        virtual_entry: "yaobow_services.p7",
    }];

    script_package::pack(
        &script_package::PackInput {
            scripts_dir: Some(&scripts_dir),
            extra_files: &extra_files,
        },
        &out,
    )
    .unwrap_or_else(|err| panic!("Failed to pack yaobow scripts: {err}"));
}

fn compile_script_bundle() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let mut modules = Vec::new();

    for (idl_file, output_file, module_path) in [
        ("crosscom.idl", "compile_crosscom.p7", "crosscom"),
        (
            "scripting_services.idl",
            "compile_scripting_services.p7",
            "scripting_services",
        ),
        ("radiance.idl", "compile_radiance.p7", "radiance"),
        ("editor.idl", "compile_editor.p7", "editor"),
        (
            "openpal3.idl",
            "compile_shared_openpal3.p7",
            "shared.openpal3",
        ),
        (
            "openpal4.idl",
            "compile_shared_openpal4.p7",
            "shared.openpal4",
        ),
        (
            "openpal5.idl",
            "compile_shared_openpal5.p7",
            "shared.openpal5",
        ),
        (
            "openswd5.idl",
            "compile_shared_openswd5.p7",
            "shared.openswd5",
        ),
        (
            "pal4_debug.idl",
            "compile_shared_pal4_debug.p7",
            "shared.pal4_debug",
        ),
    ] {
        let output = out_path(output_file);
        generate_p7_binding(idl_file, &output);
        modules.push((output, module_path.to_string()));
    }

    modules.extend(
        script_package::collect_script_modules(
            &workspace_root.join("radiance/radiance_scripting/scripts"),
            "radiance_scripting",
        )
        .unwrap_or_else(|err| panic!("Failed to collect radiance scripts: {err}")),
    );
    modules.extend(
        script_package::collect_script_modules(&manifest_dir.join("scripts"), "yaobow")
            .unwrap_or_else(|err| panic!("Failed to collect yaobow scripts: {err}")),
    );
    modules.push((
        out_path("yaobow_services.p7"),
        "yaobow.yaobow_services".to_string(),
    ));

    let sources = modules
        .iter()
        .map(|(source_path, module_path)| script_package::SourceModule {
            source_path,
            module_path,
        })
        .collect::<Vec<_>>();
    let root = manifest_dir.join("scripts/app.p7");
    script_package::compile(
        &script_package::CompileInput {
            root_module_path: "yaobow.app",
            root_source_path: &root,
            modules: &sources,
        },
        &out_path("yaobow.p7bc"),
    )
    .unwrap_or_else(|err| panic!("Failed to precompile yaobow scripts: {err}"));
}

fn generate_p7_binding(idl_file: &str, output: &Path) {
    let dependencies = crosscom_ccidl::generate_protosept_to_file(&idl_path(idl_file), output)
        .unwrap_or_else(|err| panic!("Failed to generate {}: {err}", output.display()));
    for dependency in dependencies {
        println!("cargo:rerun-if-changed={}", dependency.display());
    }
}

fn emit_rerun_if_changed_recursive(dir: &std::path::Path) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            emit_rerun_if_changed_recursive(&path);
        } else {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}
