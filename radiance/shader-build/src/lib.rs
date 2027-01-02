//! Shared build-time GLSL→SPIR-V compilation helper and pure-Rust SPIR-V
//! UBO layout inspector for `radiance` and game crates.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

pub mod spirv_reflect;
mod webgpu;

pub fn target_supports_webgpu() -> bool {
    std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("unknown")
}
pub fn target_supports_spirv() -> bool {target_supports_vulkan() || target_supports_webgpu()}

/// Returns `true` when Cargo's target OS uses Vulkan shaders.
pub fn target_supports_vulkan() -> bool {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    matches!(
        target_os.as_str(),
        "windows" | "linux" | "macos" | "ios" | "android"
    )
}

/// Compile a GLSL shader at `shader_dir.join(shader_rel)` to `out_path` using
/// `glslc`, emitting `cargo:rerun-if-changed` for the shader and every
/// transitive `#include "..."` dependency.
pub fn compile_vulkan_shader(
    shader_dir: &Path,
    shader_rel: &str,
    out_path: &Path,
    extra_include_dirs: &[&Path],
) -> Vec<PathBuf> {
    compile_vulkan_shader_variant(shader_dir, shader_rel, out_path, extra_include_dirs, &[])
}

pub fn compile_vulkan_shader_variant(
    shader_dir: &Path,
    shader_rel: &str,
    out_path: &Path,
    extra_include_dirs: &[&Path],
    defines: &[&str],
) -> Vec<PathBuf> {
    let input_path = shader_dir.join(shader_rel);
    let entry_path = std::fs::canonicalize(&input_path).unwrap_or_else(|err| {
        panic!(
            "Failed to locate shader '{}' under '{}': {}",
            shader_rel,
            shader_dir.display(),
            err
        )
    });

    let mut include_dirs = Vec::with_capacity(1 + extra_include_dirs.len());
    include_dirs.push(shader_dir.to_path_buf());
    for dir in extra_include_dirs {
        include_dirs.push((*dir).to_path_buf());
    }

    let mut deps = Vec::new();
    let mut visited = HashSet::new();
    collect_includes(&entry_path, &include_dirs, &mut visited, &mut deps);
    for dep in &deps {
        println!("cargo:rerun-if-changed={}", dep.display());
    }

    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).unwrap_or_else(|err| {
            panic!(
                "Failed to create shader output dir '{}': {}",
                parent.display(),
                err
            )
        });
    }

    let mut cmd = Command::new("glslc");
    if target_supports_webgpu() {
        // The same shader equations are compiled, with WebGPU descriptor ABI
        // lowering only (separate texture/sampler, uniform specialization).
        let mut preprocess = Command::new("glslc");
        preprocess.arg("-E").arg(&input_path);
        for dir in &include_dirs {preprocess.arg("-I").arg(dir);}
        for define in defines {preprocess.arg(format!("-D{define}"));}
        let result=preprocess.output().expect("execute glslc preprocessor");
        assert!(result.status.success(),"preprocess {shader_rel}: {}",String::from_utf8_lossy(&result.stderr));
        let lowered=webgpu::lower(&String::from_utf8(result.stdout).expect("UTF8 shader"));
        let temp=out_path.with_extension(input_path.extension().unwrap());
        std::fs::write(&temp,lowered).expect("write WebGPU shader input");
        cmd.arg(&temp);
    } else {cmd.arg(&input_path);}
    for dir in &include_dirs {
        cmd.arg("-I").arg(dir);
    }
    for define in defines {
        cmd.arg(format!("-D{define}"));
    }
    cmd.arg("-o").arg(out_path);

    let output = cmd.output().unwrap_or_else(|err| {
        panic!(
            "Failed to find or execute glslc for shader {}: {}. Ensure the Vulkan SDK is installed and glslc is in PATH.",
            shader_rel, err
        )
    });

    if !output.status.success() {
        panic!(
            "Failed to compile shader {} with glslc: stderr: {} stdout: {}",
            shader_rel,
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
    }

    if !output.stdout.is_empty() {
        println!("{}", String::from_utf8_lossy(&output.stdout));
    }
    if !output.stderr.is_empty() {
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
    }

    deps
}

fn collect_includes(
    file: &Path,
    include_dirs: &[PathBuf],
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    let canonical = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    if !visited.insert(canonical.clone()) {
        return;
    }
    out.push(canonical.clone());

    let Ok(source) = std::fs::read_to_string(&canonical) else {
        return;
    };
    let parent = canonical.parent();
    for line in source.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("#include") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(after_quote) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(end_quote) = after_quote.find('"') else {
            continue;
        };
        let inc = &after_quote[..end_quote];
        if let Some(resolved) = resolve_include(inc, parent, include_dirs) {
            collect_includes(&resolved, include_dirs, visited, out);
        }
    }
}

fn resolve_include(inc: &str, parent: Option<&Path>, include_dirs: &[PathBuf]) -> Option<PathBuf> {
    if let Some(dir) = parent {
        let candidate = dir.join(inc);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    for dir in include_dirs {
        let candidate = dir.join(inc);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
