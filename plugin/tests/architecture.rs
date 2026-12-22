//! Layer rules, checked on the source text.

use std::fs;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(rust_files(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            files.push(path);
        }
    }
    files
}

fn src(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(rel)
}

/// Code before the `#[cfg(test)]` module, so tests may use whatever they need.
fn production_code(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    match text.find("#[cfg(test)]") {
        Some(i) => text[..i].to_owned(),
        None => text,
    }
}

fn assert_free_of(files: &[PathBuf], forbidden: &[&str]) {
    for file in files {
        let code = production_code(file);
        for word in forbidden {
            assert!(
                !code.contains(word),
                "{} must not use {word}",
                file.display()
            );
        }
    }
}

#[test]
fn domain_is_pure() {
    assert_free_of(
        &rust_files(&src("domain")),
        &[
            "crate::config",
            "crate::ports",
            "crate::app",
            "crate::adapters",
            "serde",
            "unsafe",
            "extern",
        ],
    );
}

#[test]
fn config_only_builds_the_domain() {
    assert_free_of(
        &[src("config.rs")],
        &[
            "crate::ports",
            "crate::app",
            "crate::adapters",
            "unsafe",
            "extern",
        ],
    );
}

#[test]
fn app_depends_on_ports_not_on_the_host() {
    assert_free_of(
        &[src("app.rs"), src("ports.rs")],
        &["crate::adapters", "serde", "unsafe", "extern"],
    );
}

#[test]
fn only_the_adapter_talks_to_the_host() {
    let others: Vec<_> = rust_files(&src(""))
        .into_iter()
        .filter(|p| !p.starts_with(src("adapters")))
        .collect();
    assert_free_of(&others, &["wasm_import_module", "no_mangle"]);
}
