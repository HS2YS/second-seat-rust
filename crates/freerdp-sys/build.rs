use std::env;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn resolve_dist(workspace: &Path) -> PathBuf {
    if let Some(val) = env::var_os("FREERDP_DIST") {
        if !val.is_empty() {
            return PathBuf::from(val);
        }
    }
    workspace.join("freerdp").join("dist")
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_freerdp_dist)");
    println!("cargo:rerun-if-env-changed=FREERDP_DIST");
    println!("cargo:rerun-if-env-changed=FREERDP_NO_LINK");
    println!("cargo:rerun-if-changed=wrapper.h");

    let is_windows = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let no_link = env::var("FREERDP_NO_LINK").as_deref() == Ok("1");
    let workspace = workspace_root();
    let dist = resolve_dist(&workspace);
    let lib_dir = dist.join("lib");
    let has_libs = lib_dir.join("freerdp3.lib").is_file();

    if !is_windows || no_link || !has_libs {
        return;
    }

    println!("cargo:rustc-cfg=has_freerdp_dist");
    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    println!("cargo:rustc-link-lib=freerdp3");
    println!("cargo:rustc-link-lib=freerdp-client3");
    println!("cargo:rustc-link-lib=winpr3");

    let include_root = dist.join("include");
    let mut include_dirs = Vec::new();
    for candidate in [
        include_root.join("freerdp3"),
        include_root.join("winpr3"),
        include_root,
    ] {
        if candidate.is_dir() {
            include_dirs.push(candidate);
        }
    }
    if let Some(parent) = dist.parent() {
        let ssl_include = parent.join("ssl").join("include");
        if ssl_include.is_dir() {
            include_dirs.push(ssl_include);
        }
    }
    let fallback_ssl_include = workspace.join("freerdp").join("ssl").join("include");
    if fallback_ssl_include.is_dir() && !include_dirs.contains(&fallback_ssl_include) {
        include_dirs.push(fallback_ssl_include);
    }

    let mut builder = bindgen::Builder::default()
        .header("wrapper.h")
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
        .clang_arg("-DWIN32")
        .clang_arg("-D_WIN64")
        .clang_arg("-DWIN32_LEAN_AND_MEAN")
        .allowlist_function("freerdp_.*|gdi_.*|PubSub_.*")
        .allowlist_type(
            "freerdp|rdpContext|rdpClientContext|rdpUpdate|rdpGdi|rdpInput|\
            RdpgfxClientContext|ChannelConnectedEventArgs|pChannelConnectedEventHandler|\
            pEventHandler|wPubSub|wEventArgs|RDP_CLIENT_ENTRY_POINTS.*|\
            FreeRDP_Settings_Keys.*",
        )
        .allowlist_var(
            "RDP_CLIENT_INTERFACE_VERSION|PIXEL_FORMAT_BGRX32|SEAT_PIXEL_FORMAT_BGRX32|\
            CONNECTION_TYPE_LAN|KBD_FLAGS_.*|PTR_FLAGS_.*|CHANNEL_RC_OK|\
            RDPGFX_DVC_CHANNEL_NAME",
        )
        .layout_tests(true)
        .derive_default(true)
        .prepend_enum_name(false);

    for dir in &include_dirs {
        builder = builder.clang_arg(format!("-I{}", dir.display()));
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let bindings = builder
        .generate()
        .expect("failed to generate FreeRDP bindings");
    bindings
        .write_to_file(out_dir.join("bindings.rs"))
        .expect("failed to write bindings.rs");
}
