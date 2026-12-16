use std::path::{Path, PathBuf};
use vergen::EmitBuilder;

mod features;

fn main() {
    features::enable_features();
    generate_comdef("yaobow.idl", "yaobow_comdef.rs");
    generate_comdef("yaobow_services.idl", "yaobow_services_comdef.rs");
    if cfg!(feature = "pal3-runtime") {
        generate_comdef("yaobow_pal3.idl", "yaobow_pal3_comdef.rs");
    }
    if cfg!(feature = "pal5-runtime") {
        generate_comdef("yaobow_pal5.idl", "yaobow_pal5_comdef.rs");
    }
    let dependencies = crosscom_ccidl::generate_script_bridge_to_file(
        &idl_path("yaobow_services.idl"),
        &out_path("yaobow_services_bridge.rs"),
        "yaobow",
        "script_bridges",
    )
    .expect("yaobow services bridge must generate");
    track_dependencies(dependencies);
    let _ = EmitBuilder::builder().all_git().emit();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo:rustc-link-lib=OpenSLES");
    }
    build_scripts();
}

fn workspace_root() -> PathBuf {
    PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn idl_path(file: &str) -> PathBuf {
    workspace_root().join("crosscom/idl").join(file)
}

fn out_path(file: &str) -> PathBuf {
    PathBuf::from(std::env::var("OUT_DIR").unwrap()).join(file)
}

fn track_dependencies(dependencies: impl IntoIterator<Item = PathBuf>) {
    for path in dependencies {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

fn generate_comdef(idl: &str, output: &str) {
    track_dependencies(
        crosscom_ccidl::generate_to_file(&idl_path(idl), &out_path(output))
            .unwrap_or_else(|error| panic!("Failed to generate {output}: {error}")),
    );
}

fn generate_p7(idl: &str, output: &Path) {
    track_dependencies(
        crosscom_ccidl::generate_protosept_to_file(&idl_path(idl), output)
            .unwrap_or_else(|error| panic!("Failed to generate {}: {error}", output.display())),
    );
}

fn build_scripts() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let scripts = manifest.join("scripts");
    let mut modules = Vec::new();
    for (enabled, stem, module) in [
        (true, "crosscom", "crosscom"),
        (true, "scripting_services", "scripting_services"),
        (true, "radiance", "radiance"),
        (true, "editor", "editor"),
        (
            cfg!(feature = "pal3-runtime"),
            "openpal3",
            "shared.openpal3",
        ),
        (cfg!(feature = "pal4"), "openpal4", "shared.openpal4"),
        (cfg!(feature = "pal4"), "pal4_debug", "shared.pal4_debug"),
        (
            cfg!(feature = "pal5-runtime"),
            "openpal5",
            "shared.openpal5",
        ),
        (
            cfg!(any(feature = "swd5", feature = "swdhc", feature = "swdcf")),
            "openswd5",
            "shared.openswd5",
        ),
        (true, "yaobow_services", "yaobow.yaobow_services"),
    ] {
        if enabled {
            let output = out_path(&format!("{stem}.p7"));
            generate_p7(&format!("{stem}.idl"), &output);
            modules.push((output, module.to_owned()));
        }
    }

    let mut authored = script_package::collect_script_modules(&scripts, "yaobow")
        .expect("yaobow scripts must collect");
    authored.retain(|(_, module)| {
        if module.starts_with("yaobow.openpal3.") {
            cfg!(feature = "pal3-runtime")
        } else if module.starts_with("yaobow.openpal4.") {
            cfg!(feature = "pal4")
        } else if module.starts_with("yaobow.openswd5.") {
            cfg!(any(feature = "swd5", feature = "swdhc", feature = "swdcf"))
        } else {
            cfg!(feature = "launcher")
        }
    });

    let mut packed = authored.clone();
    packed.push((
        out_path("yaobow_services.p7"),
        "yaobow.yaobow_services".to_owned(),
    ));
    let entries: Vec<_> = packed
        .iter()
        .map(|(_, module)| {
            format!(
                "{}.p7",
                module.strip_prefix("yaobow.").unwrap().replace('.', "/")
            )
        })
        .collect();
    let extras: Vec<_> = packed
        .iter()
        .zip(&entries)
        .map(|((source, _), entry)| script_package::ExtraFile {
            source_path: source,
            virtual_entry: entry,
        })
        .collect();
    script_package::pack(
        &script_package::PackInput {
            scripts_dir: None,
            extra_files: &extras,
        },
        &out_path("yaobow.ypk"),
    )
    .expect("yaobow script bundle must pack");

    modules.extend(authored);
    modules.extend(
        script_package::collect_script_modules(
            &workspace_root().join("radiance/radiance_scripting/scripts"),
            "radiance_scripting",
        )
        .expect("radiance scripts must collect"),
    );

    // One artifact shares engine modules across all selected factories.
    let mut root = String::new();
    if cfg!(feature = "pal3-runtime") {
        root.push_str("import yaobow.openpal3.factory as pal3_factory;\n");
    }
    if cfg!(feature = "pal4") {
        root.push_str("import yaobow.openpal4.factory as pal4_factory;\n");
    }
    if cfg!(any(feature = "swd5", feature = "swdhc", feature = "swdcf")) {
        root.push_str("import yaobow.openswd5.factory as swd5_factory;\n");
    }
    if cfg!(feature = "launcher") {
        root.push_str("import scripting_services;\nimport yaobow.yaobow_services;\nimport yaobow.app;\n\
            pub fn init(ctx: &scripting_services.IHostContext) -> &yaobow_services.IYaobowScriptApp {\n\
                return app.init(ctx);\n}\n");
    } else {
        root.push_str("pub fn init() -> int { return 0; }\n");
    }
    let root_path = out_path("composition.p7");
    std::fs::write(&root_path, root).expect("composition root must write");
    let sources: Vec<_> = modules
        .iter()
        .map(|(source_path, module_path)| script_package::SourceModule {
            source_path,
            module_path,
        })
        .collect();
    script_package::compile(
        &script_package::CompileInput {
            root_module_path: "yaobow.composition",
            root_source_path: &root_path,
            modules: &sources,
        },
        &out_path("yaobow.p7bc"),
    )
    .expect("yaobow scripts must precompile");
}
