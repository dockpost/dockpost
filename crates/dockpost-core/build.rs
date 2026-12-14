use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Builds the Graph provider as a WebAssembly component for the core to embed, and the
/// misbehaving provider its tests load; takes the JMAP provider from what `npm run build`
/// put in `dist-addons/`.
fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let providers = out.join("providers");
    let status = Command::new(env::var("CARGO").unwrap())
        .args([
            "build",
            "--locked",
            "--release",
            "--target",
            "wasm32-wasip2",
        ])
        .args(["--package", "dockpost-graph-provider"])
        .args(["--package", "dockpost-test-provider", "--target-dir"])
        .arg(&providers)
        // Flags and wrappers meant for the host build (clippy, coverage) don't apply here.
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .status()
        .expect("cargo runs");
    assert!(status.success(), "building the provider components failed");

    let release = providers.join("wasm32-wasip2/release");
    let test = release.join("dockpost_test_provider.wasm");
    let graph = release.join("dockpost_graph_provider.wasm");
    println!("cargo:rustc-env=DOCKPOST_TEST_PROVIDER={}", test.display());
    println!(
        "cargo:rustc-env=DOCKPOST_GRAPH_PROVIDER={}",
        graph.display()
    );
    let (manifest, component) = dist_addon("dockpost.jmap", &out);
    println!(
        "cargo:rustc-env=DOCKPOST_JMAP_MANIFEST={}",
        manifest.display()
    );
    println!(
        "cargo:rustc-env=DOCKPOST_JMAP_PROVIDER={}",
        component.display()
    );
    for path in [
        "../dockpost-test-provider",
        "../dockpost-graph-provider",
        "../dockpost-jmap/src",
        "../dockpost-model/src",
        "../../wit",
        "../../Cargo.lock",
        "../../dist-addons",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
}

/// The manifest and component of provider `id` in `dist-addons/`: a local build in a folder
/// of that name, or else the package `<id>.zip`, unpacked into `out`.
fn dist_addon(id: &str, out: &Path) -> (PathBuf, PathBuf) {
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist-addons");
    let local = dist.join(id);
    if local.is_dir() {
        return (local.join("addon.toml"), local.join("component.wasm"));
    }
    let zip = dist.join(format!("{id}.zip"));
    let file = fs::File::open(&zip)
        .unwrap_or_else(|e| panic!("{}: {e}; run `npm run build` first", zip.display()));
    let mut archive = zip::ZipArchive::new(file).expect("a zip archive");
    let dir = out.join(id);
    fs::create_dir_all(&dir).unwrap();
    for name in ["addon.toml", "component.wasm"] {
        let mut bytes = Vec::new();
        archive
            .by_name(name)
            .unwrap_or_else(|e| panic!("{}: {name}: {e}", zip.display()))
            .read_to_end(&mut bytes)
            .unwrap();
        fs::write(dir.join(name), bytes).unwrap();
    }
    (dir.join("addon.toml"), dir.join("component.wasm"))
}
