mod support;
use sand_lang::{OverlayFiles, analyze_tests};
use std::path::PathBuf;
use support::*;

const SOURCE: &str = include_str!("fixtures/authored_tests.sand");

#[test]
fn production_omits_test_entries_and_test_builds_emit_wrappers() {
    let production = analyze_one(SOURCE);
    let prod_pack = compile(&production);
    assert_eq!(production.tests.len(), 10);
    assert_eq!(
        production.tests[2].setup.as_deref(),
        Some("test_probe:setup_reload")
    );
    assert!(production.tests[2].reload);
    assert_eq!(production.tests[3].players, 2);
    assert_eq!(production.tests[4].ticks, Some(2));
    assert_eq!(production.tests[5].input[1].player, 2);
    assert_eq!(production.tests[5].input[1].tick, 5);
    assert!(
        !prod_pack
            .resources
            .keys()
            .any(|path| path.contains("owned_packages") || path.contains("sand.lang_test"))
    );
    let root = PathBuf::from("/test/pack.sand");
    let files = OverlayFiles::in_memory([(root.clone(), SOURCE)]);
    let tests = analyze_tests(sand_lang::load(&root, &files));
    let test_pack = compile(&tests);
    for (index, case) in tests.tests.iter().enumerate() {
        let (_, runner) = case.runner.split_once(':').unwrap();
        let file = path_for(runner);
        assert!(test_pack.resources.contains_key(&file));
        assert!(test_pack.resources.values().any(|bytes| {
            String::from_utf8_lossy(bytes).contains(&format!("__SAND_TEST_{index}_PASS__"))
        }));
    }
}
fn path_for(name: &str) -> String {
    format!("data/test_probe/function/{name}.mcfunction")
}

#[test]
fn test_diagnostics_enforce_shape_context_and_runtime_isolation() {
    for (body, message) in [
        (
            "#[test] fn invalid(a: number) -> bool { return true; }",
            "plain function",
        ),
        ("#[test] fn invalid() { }", "plain function"),
        (
            "#[test(players = 0)] fn invalid() -> bool { return true; }",
            "test players must be in 1..=4",
        ),
        (
            "#[test(players = 1, ticks = 2, input = [move_player(at = 2, player = 1, x = 0, y = 80, z = 0)])] fn invalid() -> bool { return true; }",
            "a tick before the final test tick",
        ),
        (
            "#[test(setup = prepare)] fn invalid() -> bool { return true; } fn prepare(x: number) {}",
            "test setup must be a parameterless server function",
        ),
        (
            "#[test] fn invalid() -> bool { delayed(); return true; } fn delayed() { wait(1, server = true); }",
            "setup must finish synchronously",
        ),
        (
            "#[test] #[load] fn invalid() -> bool { return true; }",
            "other function attributes",
        ),
        (
            "#[test] fn invalid() -> bool { kill(); return true; }",
            "without a player or entity",
        ),
        (
            "#[test] fn sample() -> bool { return true; } fn runtime() { sample(); }",
            "only be called by other tests",
        ),
        (
            "fn runtime() { assert!(false); }",
            "only available inside a Sand test",
        ),
    ] {
        let source = format!("#![pack(namespace = \"test_probe\")]\n{body}");
        let diagnostics = errors(&analyze_one(&source));
        assert!(
            diagnostics.iter().any(|d| d.contains(message)),
            "{body}: {diagnostics:?}"
        );
    }
}

#[test]
fn source_map_points_to_real_operations_and_emitted_functions() {
    let analysis = analyze_one(
        r#"
#![pack(namespace = "source_probe")]
global state S { value: number }
fn run(n: number) {
    if n > 0 { S.value = 7; }
}
"#,
    );
    let pack = compile(&analysis);
    let map = analysis.source_map().unwrap();
    let module = &serde_json::to_value(&analysis.program.as_ref().unwrap().modules[0]).unwrap();
    let function = &map["functions"][0];
    assert!(
        pack.resources
            .contains_key(function["resource"].as_str().unwrap())
    );
    let mut nested = false;
    for entry in map["entries"].as_array().unwrap() {
        let pointer = entry["pointer"].as_str().unwrap();
        if pointer.contains("/action/then/") {
            nested = true;
            let operation = module.pointer(pointer).unwrap();
            assert_eq!(operation["origin"], entry["source"]);
        }
    }
    assert!(nested);
    assert_eq!(analysis.source_map().unwrap(), map);
}

#[test]
fn source_map_links_nested_and_macro_commands_to_authored_statements() {
    let source = r#"
#![pack(namespace = "source_probe")]
player state Settings { amount: number = 2 }
#[player]
fn run() {
    if Settings.amount > 0 { give_item(Item::Bread, count = Settings.amount); }
}
"#;
    let analysis = analyze_one(source);
    let pack = compile(&analysis);
    let map = analysis.source_map().unwrap();
    assert_eq!(map["format_version"], 2);
    let commands = map["commands"].as_object().unwrap();
    let root = &commands["data/source_probe/function/run.mcfunction"][0];
    assert!(root["lines"]["start"].as_u64().unwrap() >= 2);
    let mut macro_mapped = false;
    let mut nested_mapped = false;
    for (path, spans) in commands {
        let content = std::str::from_utf8(&pack.resources[path]).unwrap();
        let mut previous_end = 0;
        for span in spans.as_array().unwrap() {
            let start = span["lines"]["start"].as_u64().unwrap() as usize;
            let end = span["lines"]["end"].as_u64().unwrap() as usize;
            assert!(
                previous_end < start && start <= end && end <= content.lines().count(),
                "{path}: {span}"
            );
            previous_end = end;
            let begin = span["source"]["start"].as_u64().unwrap() as usize;
            let finish = span["source"]["end"].as_u64().unwrap() as usize;
            for command in content.lines().skip(start - 1).take(end - start + 1) {
                if command == "$give @s $(item) $(count)" {
                    macro_mapped = true;
                    assert!(source[begin..finish].starts_with("give_item("));
                }
                if path.ends_with("/then.mcfunction") && command.contains("/give with storage ") {
                    nested_mapped = true;
                    assert!(source[begin..finish].starts_with("give_item("));
                }
            }
        }
    }
    let emitted: Vec<_> = commands
        .keys()
        .map(|path| (path, std::str::from_utf8(&pack.resources[path]).unwrap()))
        .collect();
    assert!(
        nested_mapped && macro_mapped,
        "nested={nested_mapped}, macro={macro_mapped}, emitted={emitted:#?}"
    );
}
