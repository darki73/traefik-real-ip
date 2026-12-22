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

const FRAMEWORKS: &[&str] = &[
    "kube",
    "k8s_openapi",
    "reqwest",
    "axum",
    "prometheus_client",
    "tokio",
];

#[test]
fn domain_is_pure() {
    let mut forbidden = vec![
        "crate::adapters",
        "crate::app",
        "crate::ports",
        "crate::runtime",
        "serde",
        "SystemTime",
    ];
    forbidden.extend(FRAMEWORKS);
    assert_free_of(&rust_files(&src("domain")), &forbidden);
}

#[test]
fn use_cases_depend_on_ports_only() {
    let mut forbidden = vec!["crate::adapters", "crate::runtime"];
    forbidden.extend(FRAMEWORKS);
    assert_free_of(&[src("app.rs"), src("ports.rs")], &forbidden);
}

#[test]
fn runtime_does_not_know_the_adapters() {
    assert_free_of(
        &[src("runtime.rs")],
        &["crate::adapters", "kube", "reqwest", "axum"],
    );
}
