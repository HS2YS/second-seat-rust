use std::env;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const COMCTL_V6_DEPENDENCY: &str = concat!(
    "  <dependency>\n",
    "    <dependentAssembly>\n",
    "      <assemblyIdentity type=\"win32\" ",
    "name=\"Microsoft.Windows.Common-Controls\" ",
    "version=\"6.0.0.0\" ",
    "processorArchitecture=\"*\" ",
    "publicKeyToken=\"6595b64144ccf1df\" ",
    "language=\"*\"/>\n",
    "    </dependentAssembly>\n",
    "  </dependency>\n",
);

fn build_manifest_with_comctl(src_manifest: &Path, out_manifest: &Path) {
    let raw = fs::read_to_string(src_manifest)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", src_manifest.display()));
    let content = if raw.contains("Microsoft.Windows.Common-Controls") {
        raw
    } else if let Some(idx) = raw.rfind("</assembly>") {
        let mut out = String::with_capacity(raw.len() + COMCTL_V6_DEPENDENCY.len());
        out.push_str(&raw[..idx]);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(COMCTL_V6_DEPENDENCY);
        out.push_str(&raw[idx..]);
        out
    } else {
        panic!(
            "invalid manifest XML in {}: missing </assembly>",
            src_manifest.display()
        );
    };
    fs::write(out_manifest, content)
        .unwrap_or_else(|e| panic!("failed to write {}: {e}", out_manifest.display()));
}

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
    println!("cargo:rerun-if-changed=../../src/seat.ico");
    println!("cargo:rerun-if-changed=../../src/setup.manifest");
    println!("cargo:rerun-if-env-changed=SEAT_DIST_DIR");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR not set"));

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let manifest_out = out_dir.join("setup.manifest");
        build_manifest_with_comctl(Path::new("../../src/setup.manifest"), &manifest_out);

        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../src/seat.ico");
        res.set_manifest_file(
            manifest_out
                .to_str()
                .expect("OUT_DIR path is not valid UTF-8"),
        );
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
