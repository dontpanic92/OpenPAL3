use std::path::PathBuf;
use vergen::EmitBuilder;

mod features;
#[cfg(feature = "pal5-runtime")]
mod lua51_build;

fn main() {
    if std::env::var("TARGET").as_deref() == Ok("wasm32-unknown-unknown") {
        let sdk=PathBuf::from(std::env::var_os("WASI_SDK_PATH").expect("WASI_SDK_PATH"));
        let libs=sdk.join("share/wasi-sysroot/lib/wasm32-wasip1");
        println!("cargo:rustc-link-search=native={}",libs.display());
        println!("cargo:rustc-link-search=native={}",libs.join("noeh").display());
        println!("cargo:rustc-link-lib=static=c");
        println!("cargo:rustc-link-lib=static=c++abi");
    }


    #[cfg(feature = "pal5-runtime")]
    lua51_build::build();
    features::enable_features();
    generate_comdef("yaobow.idl", "yaobow_comdef.rs");
    if cfg!(feature = "pal3-runtime") {
        generate_comdef("yaobow_pal3.idl", "yaobow_pal3_comdef.rs");
    }
    if cfg!(feature = "pal5-runtime") {
        generate_comdef("yaobow_pal5.idl", "yaobow_pal5_comdef.rs");
    }
    let _ = EmitBuilder::builder().all_git().emit();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo:rustc-link-lib=OpenSLES");
    }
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
