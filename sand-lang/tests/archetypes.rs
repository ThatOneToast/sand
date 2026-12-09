mod support;

use sand::advanced::compiler::Compiler;
use support::*;

const SOURCE: &str = include_str!("fixtures/archetypes.sand");

#[test]
fn archetypes_spawn_and_bind_canonical_component_lifecycles() {
    let analysis = analyze_one(SOURCE);
    let pack = compile(&analysis);
    assert!(
        function(&pack, "archetype_probe/function/create").contains(
            "positioned 0 110 0 summon minecraft:armor_stand run function archetype_probe:"
        )
    );
    let commands = pack
        .resources
        .iter()
        .filter(|(path, _)| path.ends_with(".mcfunction"))
        .map(|(_, text)| std::str::from_utf8(text).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    for required in [
        "function archetype_probe:initialize",
        "function archetype_probe:cleanup",
        "type=minecraft:pig",
        "scoreboard players reset @s",
        "unless entity @s[tag=",
    ] {
        assert!(commands.contains(required), "{required}");
    }
    for (phase, callback) in [("initialize", "initialize"), ("cleanup", "cleanup")] {
        let lifecycle = pack
            .resources
            .iter()
            .find_map(|(path, bytes)| {
                let text = std::str::from_utf8(bytes).ok()?;
                (path.ends_with(&format!("/{phase}.mcfunction"))
                    && text
                        .lines()
                        .any(|line| line == format!("function archetype_probe:{callback}")))
                .then_some(text)
            })
            .expect("the shared lifecycle invokes the authored callback");
        let mut lines = lifecycle.lines();
        let guard = lines.next().unwrap();
        let tag = guard
            .strip_prefix("execute if entity @s[tag=")
            .unwrap()
            .strip_suffix("] run return 0")
            .unwrap();
        assert_eq!(lines.next(), Some(format!("tag @s add {tag}").as_str()));
        assert_eq!(lines.last(), Some(format!("tag @s remove {tag}").as_str()));
    }
    let encoded = serde_json::to_vec(&analysis.program.unwrap()).unwrap();
    let decoded = Compiler::decode(&encoded, &Default::default()).unwrap();
    assert_eq!(
        pack.resources,
        Compiler::compile(&decoded).unwrap().resources
    );
}

#[test]
fn archetypes_require_distinct_entity_components() {
    for (old, invalid, expected) in [
        (
            "entity state Memory",
            "player state Memory",
            "archetype components require entity State",
        ),
        (
            "components: [Memory]",
            "components: [Memory, Memory]",
            "duplicate archetype component",
        ),
        (
            "adopt_every: 4",
            "adopt_every: 0",
            "expected a value from 1",
        ),
    ] {
        let diagnostics = errors(&analyze_one(&SOURCE.replacen(old, invalid, 1)));
        assert!(
            diagnostics.iter().any(|error| error.contains(expected)),
            "{diagnostics:?}"
        );
    }
}

#[test]
fn archetype_private_objectives_cannot_alias_state_fields() {
    let mut program = analyze_one(SOURCE).program.unwrap();
    let module = &mut program.modules[0];
    let mut state = module
        .states
        .iter()
        .find(|state| state.scope == "entity")
        .unwrap()
        .clone();
    state.id = module.archetypes[0].id.clone();
    state.fields[0].name = "archetype_version".into();
    module.states.push(state);
    let diagnostics = Compiler::compile(&program).unwrap_err();
    assert!(
        diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("collides with an automatic state declaration")),
        "{diagnostics:?}"
    );
}

const VERSIONED: &str = r#"
#![pack(namespace = "archetype_upgrade", minecraft = "26.2")]
entity state Memory { rank: number = 1 }
archetype Sentinel {
    entity: Entity::ArmorStand,
    components: [Memory],
    version: 3,
    reconcile_every: 4,
    migrations: [{ from: 1, to: 2, action: first }, { from: 2, to: 3, action: second }],
}
fn first() { Memory.rank += 2; }
fn second() { Memory.rank *= 3; }
"#;

#[test]
fn archetype_versions_export_migrations_and_reconciliation_through_the_shared_planner() {
    let analysis = analyze_one(VERSIONED);
    let pack = compile(&analysis);
    for (path, callback, version) in [("1_2", "first", 2), ("2_3", "second", 3)] {
        let suffix = format!("/migrate/{path}.mcfunction");
        let (_, bytes) = pack
            .resources
            .iter()
            .find(|(path, _)| path.ends_with(&suffix))
            .unwrap();
        let body = std::str::from_utf8(bytes).unwrap();
        let mut lines = body.lines();
        assert_eq!(
            lines.next().unwrap(),
            format!("function archetype_upgrade:{callback}")
        );
        let commit = lines.next().unwrap();
        assert!(commit.starts_with("scoreboard players set @s "));
        assert!(commit.ends_with(&format!(" {version}")));
    }
    assert!(
        pack.resources
            .keys()
            .any(|path| path.ends_with("/reconcile_tick.mcfunction"))
    );
    let encoded = serde_json::to_vec(&analysis.program.unwrap()).unwrap();
    let decoded = Compiler::decode(&encoded, &Default::default()).unwrap();
    assert_eq!(
        Compiler::compile(&decoded).unwrap().resources,
        pack.resources
    );
}

#[test]
fn archetype_migration_callbacks_are_synchronous_and_versions_form_a_path() {
    for (before, after, expected) in [
        (
            "Memory.rank += 2;",
            "wait(1); Memory.rank += 2;",
            "synchronously",
        ),
        ("to: 2, action: first", "to: 3, action: first", "migration"),
    ] {
        let diagnostics = analyze_one(&VERSIONED.replacen(before, after, 1))
            .compile()
            .unwrap_err();
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.to_lowercase().contains(expected)),
            "{diagnostics:?}"
        );
    }
}

const BINDINGS: &str = include_str!("fixtures/archetype_bindings.sand");

#[test]
fn archetype_bindings_use_canonical_native_initialization_reconciliation_and_cleanup() {
    let analysis = analyze_one(BINDINGS);
    let pack = compile(&analysis);
    let commands = pack
        .resources
        .iter()
        .filter(|(path, _)| path.ends_with(".mcfunction"))
        .map(|(_, text)| std::str::from_utf8(text).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "tag @s add sentinel_bound",
        "matches 1 run tag @s add sentinel_charged",
        "matches 1 run tag @s remove sentinel_charged",
        "data modify entity @s NoGravity set value 1b",
        "data remove entity @s NoGravity",
        "tag @s remove sentinel_bound",
        "$attribute @s minecraft:max_health base set $(value)",
        "$attribute @s minecraft:movement_speed base set $(value)",
        "double 0.001 run scoreboard players get @s",
        "item replace entity @s armor.head with minecraft:iron_helmet",
        "effect give @s minecraft:speed 5 1 true",
    ] {
        assert!(commands.contains(expected), "{expected}");
    }
    let encoded = serde_json::to_vec(&analysis.program.unwrap()).unwrap();
    let decoded = Compiler::decode(&encoded, &Default::default()).unwrap();
    assert_eq!(
        Compiler::compile(&decoded).unwrap().resources,
        pack.resources
    );
}

#[test]
fn archetype_bindings_reject_invalid_ownership_and_fields() {
    for (old, invalid, expected) in [
        (
            "sentinel_bound",
            "__sand.a.fake",
            "invalid or reserved entity tag",
        ),
        (
            "when: Memory.charged",
            "when: Other.enabled",
            "composed entity State",
        ),
        ("sentinel_charged", "sentinel_bound", "owned by both"),
        ("native: no_gravity", "native: health", "expected glowing"),
        (
            "value: GuardStats.hearts",
            "value: Memory.charged",
            "numeric State field",
        ),
        (
            "components: [GuardStats]",
            "components: [Memory]",
            "composed entity State",
        ),
        ("Entity::Zombie", "Entity::ArmorStand", "unsupported on"),
        (
            "operation: add_value",
            "operation: unknown",
            "expected add_value",
        ),
        (
            "Attribute::MovementSpeed",
            "Attribute::MaxHealth",
            "owned by both",
        ),
        (
            "equipment: EquipmentSlot::Head",
            "equipment: EquipmentSlot::Body",
            "no equipment slot named",
        ),
    ] {
        let analysis = analyze_one(&BINDINGS.replacen(old, invalid, 1));
        let diagnostics = analysis.compile().unwrap_err();
        assert!(
            diagnostics.iter().any(|d| d.message.contains(expected)),
            "{diagnostics:?}"
        );
    }
}
