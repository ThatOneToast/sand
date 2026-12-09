//! Exercise portable diagnostics through the language CLI.
use std::{fs, process::Command};

#[test]
fn check_rejects_the_same_unsupported_mob_binding_as_build() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("pack.sand");
    fs::write(
        &root,
        r#"#![pack(namespace = "probe", minecraft = "26.2")]
entity state Health { current: float = 8.0 }
archetype Spider {
    entity: Entity::Spider,
    components: [Health],
    bindings: [{ health: Health.current }],
}
"#,
    )
    .unwrap();
    for action in ["check", "build"] {
        let result = Command::new(env!("CARGO_BIN_EXE_sand"))
            .args(["lang", action])
            .arg(&root)
            .output()
            .unwrap();
        let diagnostics = String::from_utf8(result.stderr).unwrap();
        assert!(!result.status.success(), "{action}");
        assert!(
            diagnostics.contains("current health bindings require a supported living mob"),
            "{diagnostics}"
        );
        assert!(diagnostics.contains(":6:26"), "{diagnostics}");
    }
    assert!(!directory.path().join("dist").exists());
}
