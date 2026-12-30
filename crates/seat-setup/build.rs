use std::env;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn pack_dist_zip(dist_dir: &Path, out_zip: &Path) {
    println!("cargo:rerun-if-changed={}", dist_dir.display());
    if !dist_dir.is_dir() {
        panic!(
            "embed-dist feature enabled, but dist directory does not exist at {}",
            dist_dir.display()
        );
    }

    let mut files: Vec<PathBuf> = fs::read_dir(dist_dir)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", dist_dir.display()))
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.is_file())
        .collect();
    files.sort();

    let out_file = File::create(out_zip)
        .unwrap_or_else(|e| panic!("failed to create {}: {e}", out_zip.display()));
    let mut writer = ZipWriter::new(out_file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    for path in files {
        println!("cargo:rerun-if-changed={}", path.display());
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        writer
            .start_file(name, options)
            .unwrap_or_else(|e| panic!("failed to start zip entry {name}: {e}"));
        let mut src =
            File::open(&path).unwrap_or_else(|e| panic!("failed to open {}: {e}", path.display()));
        io::copy(&mut src, &mut writer)
            .unwrap_or_else(|e| panic!("failed to pack {}: {e}", path.display()));
    }

    writer
        .finish()
        .unwrap_or_else(|e| panic!("failed to finalize {}: {e}", out_zip.display()));
}

fn main() {
    println!("cargo:rerun-if-changed=../../assets/seat.ico");
    println!("cargo:rerun-if-changed=../../assets/setup.manifest");
    println!("cargo:rerun-if-env-changed=SEAT_DIST_DIR");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR not set"));

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/seat.ico");
        res.set_manifest_file("../../assets/setup.manifest");
        if let Err(err) = res.compile() {
            panic!("failed to compile Windows resources: {err}");
        }
    }

    if env::var_os("CARGO_FEATURE_EMBED_DIST").is_some() {
        let dist_dir = env::var_os("SEAT_DIST_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("../../dist"));
        pack_dist_zip(&dist_dir, &out_dir.join("dist.zip"));
    }
}
