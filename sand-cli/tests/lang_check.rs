//! Exercise portable diagnostics through the language CLI.
use std::{fs, process::Command};

#[test]
fn git_dependencies_fetch_transitively_and_check_against_the_offline_lock() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let create_repo = |name: &str, source: &str, manifest: Option<serde_json::Value>| {
        let path = root.join(name);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("lib.sand"), source).unwrap();
        if let Some(manifest) = manifest {
            fs::write(path.join("sand.dependencies.json"), manifest.to_string()).unwrap();
        }
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(&path)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output);
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "--template=", "--object-format=sha1"]);
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=Sand",
            "-c",
            "user.email=tests@example.invalid",
            "commit",
            "-m",
            "library",
        ]);
        serde_json::json!({
            "name":name,
            "git":format!("file://{}", path.canonicalize().unwrap().display()),
            "rev":git(&["rev-parse", "HEAD"]),
        })
    };
    let leaf = create_repo("leaf", "pub fn value() -> number { return 4; }", None);
    let shared = create_repo(
        "shared",
        "pub fn value() -> number { return leaf::value(); }",
        Some(serde_json::json!({"dependencies":[leaf]})),
    );
    fs::write(
        root.join("pack.sand"),
        "#![pack(namespace = \"probe\", minecraft = \"26.2\")]\npub fn run() -> number { return shared::value(); }\n",
    ).unwrap();
    fs::write(
        root.join("sand.dependencies.json"),
        serde_json::json!({"dependencies":[shared]}).to_string(),
    )
    .unwrap();
    let run = |action| {
        let output = Command::new(env!("CARGO_BIN_EXE_sand"))
            .args(["lang", action])
            .arg(root)
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let (success, error) = run("check");
    assert!(!success && error.contains("sand lang fetch"), "{error}");
    let (success, error) = run("fetch");
    assert!(success, "{error}");
    let (success, error) = run("check");
    assert!(!success && error.contains("sand lang lock"), "{error}");
    let (success, error) = run("lock");
    assert!(success, "{error}");
    fs::rename(root.join("leaf"), root.join("leaf-offline")).unwrap();
    fs::rename(root.join("shared"), root.join("shared-offline")).unwrap();
    let (success, error) = run("check");
    assert!(success, "{error}");
    let lock = fs::read_to_string(root.join("sand.dependencies.lock")).unwrap();
    assert!(lock.contains(shared["rev"].as_str().unwrap()));
    let cached = fs::read_dir(root.join(".sand-git"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    fs::write(
        cached.path().join("lib.sand"),
        "pub fn value() -> number { return 99; }",
    )
    .unwrap();
    let (success, error) = run("check");
    assert!(
        !success && error.contains("dependency contents changed"),
        "{error}"
    );
    let (success, error) = run("lock");
    assert!(!success && error.contains("has local changes"), "{error}");
}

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
