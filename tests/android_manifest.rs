#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The phone's library builds from its own manifest. A `[patch]` and an exact pin in the root
//! do not reach it, so what has to agree is checked here.
use std::fs;
use std::path::Path;

fn manifest(rel: &str) -> toml_edit::DocumentMut {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .parse()
        .unwrap()
}

fn locked(rel: &str) -> Vec<String> {
    let lock = manifest(rel);
    lock["package"]
        .as_array_of_tables()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn the_phone_builds_the_patched_crates_the_server_builds() {
    let root = manifest("Cargo.toml");
    let phone = manifest("android/native/Cargo.toml");
    let built = locked("android/native/Cargo.lock");
    let patches = root["patch"]["crates-io"].as_table().unwrap();
    for (name, patch) in patches {
        // A patched crate the phone's tree does not hold needs no patch there.
        if !built.iter().any(|b| b == name) {
            continue;
        }
        let rev = |item: &toml_edit::Item| item["rev"].as_str().map(str::to_string);
        let there = phone
            .get("patch")
            .and_then(|p| p.get("crates-io"))
            .and_then(|p| p.get(name));
        assert_eq!(
            there.and_then(rev),
            rev(patch),
            "{name} is patched for the server and not, or not the same, for the phone"
        );
    }
}

#[test]
fn the_phone_pins_llama_where_the_server_does() {
    let root = manifest("Cargo.toml");
    let phone = manifest("android/native/Cargo.toml");
    let pin = |doc: &toml_edit::DocumentMut| {
        doc["dependencies"]["llama-cpp-2"]["version"]
            .as_str()
            .map(str::to_string)
    };
    assert!(pin(&root).is_some_and(|v| v.starts_with('=')));
    assert_eq!(pin(&phone), pin(&root));
    assert_eq!(
        root["dependencies"]["llama-cpp-sys-2"]["version"].as_str(),
        root["dependencies"]["llama-cpp-2"]["version"].as_str(),
        "the wrapper and the library under it are pinned as a pair"
    );
}
