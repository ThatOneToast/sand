mod support;
use support::*;

use sand_lang::{DEPENDENCY_LOCK, OverlayFiles};
use std::path::Path;

const MAIN: &str = r#"
#![pack(namespace = "links", minecraft = "26.2")]
const BASE: number = 99;
use rewards::grant;
pub fn run() { if grant() == 7 { raw!("say __SAND_LANGUAGE_OK__"); } }
"#;
const MANIFEST: &str = r#"{"dependencies":[{"name":"rewards","path":"./libs/rewards"}]}"#;
const LIBRARY: &str = r#"
mod rules;
const BASE: number = 3;
pub fn grant() -> number { return rules::points(); }
"#;
const CHILD: &str =
    "pub fn points() -> number { return crate::BASE + crate::bonus::additional(); }";
const TRANSITIVE: &str = r#"{"dependencies":[{"name":"bonus","path":"../extra"}]}"#;
const EXTRA: &str = "pub fn additional() -> number { return 4; }";
const FILES: [(&str, &str); 6] = [
    ("pack.sand", MAIN),
    ("sand.dependencies.json", MANIFEST),
    ("libs/rewards/lib.sand", LIBRARY),
    ("libs/rewards/rules.sand", CHILD),
    ("libs/rewards/sand.dependencies.json", TRANSITIVE),
    ("libs/extra/lib.sand", EXTRA),
];

#[test]
fn local_libraries_resolve_their_own_crate_and_export_under_the_alias() {
    let analysis = analyze(&FILES);
    let pack = compile(&analysis);
    assert!(function(&pack, "links/function/run").contains("function links:rewards/grant"));
    assert!(
        function(&pack, "links/function/rewards/rules/points")
            .contains("function links:rewards/bonus/additional")
    );
    assert_eq!(analysis.package.owned_files().count(), 1);
}

#[test]
fn lock_pins_transitive_files_and_local_libraries_reject_cycles() {
    let first = analyze(&FILES);
    let lock = first.package.dependency_lock();
    let mut files = FILES.to_vec();
    files.push((DEPENDENCY_LOCK, &lock));
    let pinned = analyze(&files);
    assert_eq!(compile(&pinned).resources, compile(&first).resources);
    files[5].1 = "pub fn additional() -> number { return 5; }";
    assert!(
        errors(&analyze(&files))
            .iter()
            .any(|error| error.contains("dependency contents changed"))
    );
    let provider = OverlayFiles::in_memory(
        files
            .iter()
            .map(|(path, text)| (Path::new("/virtual").join(path), *text)),
    );
    let refreshed = sand_lang::load_for_lock(Path::new(ROOT), &provider);
    assert!(refreshed.diagnostics.is_empty());
    assert_ne!(refreshed.dependency_lock(), lock);

    files.pop();
    files.push((
        "libs/extra/sand.dependencies.json",
        r#"{"dependencies":[{"name":"back","path":"../rewards"}]}"#,
    ));
    assert!(
        errors(&analyze(&files))
            .iter()
            .any(|error| error.contains("dependency cycle"))
    );
}

#[test]
fn library_privacy_and_host_alias_collisions_are_diagnosed() {
    let mut files = FILES;
    files[0].1 = r#"#![pack(namespace = "links")] fn test() { let _ = rewards::BASE; }"#;
    assert!(
        errors(&analyze(&files))
            .iter()
            .any(|error| error.contains("is private"))
    );
    files[0].1 = r#"#![pack(namespace = "links")] mod rewards {}"#;
    assert!(
        errors(&analyze(&files))
            .iter()
            .any(|error| error.contains("conflicting dependency name"))
    );
}
