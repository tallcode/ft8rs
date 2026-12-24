use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    bind_jtdx();
    link_fftw_when_enabled();
    for name in ["ALLCALL7.TXT", "cty.dat", "cty.dat_copyright.txt"] {
        println!("cargo:rerun-if-changed={name}");
        copy_runtime_file_to_binary_dir(name);
    }

    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_LIBDIR");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_SYSROOT_DIR");
}

fn copy_runtime_file_to_binary_dir(name: &str) {
    let Ok(manifest_dir) = env::var("CARGO_MANIFEST_DIR") else {
        return;
    };
    let source = PathBuf::from(manifest_dir).join(name);
    if !source.exists() {
        return;
    }
    let Some(binary_dir) = cargo_binary_dir() else {
        return;
    };
    if let Err(err) = fs::create_dir_all(&binary_dir) {
        panic!(
            "failed to create binary directory {} for {name}: {err}",
            binary_dir.display()
        );
    }
    let target = binary_dir.join(name);
    if let Err(err) = fs::copy(&source, &target) {
        panic!(
            "failed to copy {} to {}: {err}",
            source.display(),
            target.display()
        );
    }
}

fn cargo_binary_dir() -> Option<PathBuf> {
    let out_dir = PathBuf::from(env::var("OUT_DIR").ok()?);
    out_dir
        .parent()
        .and_then(|path| path.parent())
        .and_then(|path| path.parent())
        .map(PathBuf::from)
}

fn link_fftw_when_enabled() {
    if env::var_os("CARGO_FEATURE_FFTW").is_none() {
        return;
    }

    emit_pkg_config_link_search("fftw3");

    // Keep the order explicit: fftw3_threads depends on fftw3. Some installs
    // provide fftw3.pc but not fftw3_threads.pc, so link the threaded library
    // explicitly after discovering the shared FFTW library search paths.
    println!("cargo:rustc-link-lib=fftw3_threads");
    println!("cargo:rustc-link-lib=fftw3");
}

fn emit_pkg_config_link_search(package: &str) {
    let Ok(output) = Command::new("pkg-config")
        .args(["--libs", package])
        .output()
    else {
        return;
    };
    if !output.status.success() {
        return;
    }
    let Ok(flags) = String::from_utf8(output.stdout) else {
        return;
    };

    for flag in flags.split_whitespace() {
        if let Some(path) = flag.strip_prefix("-L") {
            if !path.is_empty() {
                println!("cargo:rustc-link-search=native={path}");
            }
        }
    }
}

// Rust privacy requires the FT8 Hybrid adapter to be a descendant of
// ft8b::state. Stage the module tree verbatim in OUT_DIR. The state module
// includes its original source exactly once, then mounts private adapters.
// No native source or algorithm is patched, even in the build directory.
fn bind_jtdx() {
    use std::path::Path;
    fn stage(src: &Path, dst: &Path, root: &Path) {
        fs::create_dir_all(dst).unwrap();
        for item in fs::read_dir(src).unwrap() {
            let path = item.unwrap().path();
            let target = dst.join(path.file_name().unwrap());
            if path.is_dir() {
                if path.file_name().unwrap() != "ft4" {
                    stage(&path, &target, root);
                }
            } else if path.ends_with("ft8b/state.rs") {
                let graph = root.join("experiment/engine/receiver/graph/native_bridge.rs");
                let host = root.join("experiment/engine/native/host.rs");
                fs::write(
                    &target,
                    format!("include!({path:?});\ninclude!({graph:?});\ninclude!({host:?});\n"),
                )
                .unwrap();
            } else if path.extension().is_some_and(|e| e == "rs") {
                fs::copy(path, target).unwrap();
            }
        }
    }
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("src/decode");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=src/decode/lib_jtdx");
    stage(&root.join("lib_jtdx"), &out.join("lib_jtdx"), &root);
    fs::write(out.join("jtdx.rs"), "pub mod lib_jtdx;\n").unwrap();
}
