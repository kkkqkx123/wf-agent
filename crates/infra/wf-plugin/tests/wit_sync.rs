use std::fs;
use std::path::PathBuf;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: PathBuf) -> String {
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

/// The canonical WIT world lives in `wf-plugin-sdk`; examples and scaffold
/// templates keep local copies so guest toolchains can build without the
/// host crate. This test fails as soon as one copy drifts.
#[test]
fn wit_copies_match_canonical_world() {
    let root = manifest_dir();
    let canonical_path = root.join("../../foundation/wf-plugin-sdk/wit/plugin.wit");
    let canonical = read(canonical_path);
    let copies = [
        root.join("examples/wasm-go/wit/plugin.wit"),
        root.join("examples/wasm-python/wit/plugin.wit"),
        root.join("../../../tools/plugin-scaffold/templates/wasm-go/wit/plugin.wit"),
        root.join("../../../tools/plugin-scaffold/templates/wasm-python/wit/plugin.wit"),
    ];
    for copy in copies {
        let content = read(copy.clone());
        assert_eq!(
            content, canonical,
            "WIT copy {} drifted from the canonical sdk world; copy crates/foundation/wf-plugin-sdk/wit/plugin.wit to it",
            copy.display()
        );
    }
}
