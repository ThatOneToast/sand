mod support;

use sand::advanced::compiler::Compiler;
use support::*;

const SOURCE: &str = include_str!("fixtures/event_composition.sand");

#[test]
fn authored_event_cycles_compile_to_portable_player_state_and_dispatch() {
    let analysis = analyze_one(SOURCE);
    let pack = compile(&analysis);
    let program = analysis.program.unwrap();
    let cycle = program.modules[0]
        .states
        .iter()
        .find(|state| state.id.path() == "sand.event_cycles")
        .unwrap();
    assert_eq!(cycle.scope, "player");
    assert!(
        cycle
            .data_fields
            .iter()
            .any(|field| field.name.contains("payload_pending"))
    );
    let emitted = function(&pack, "event_composition/function/sand_event/opened");
    assert!(emitted.contains("scoreboard players set @s"));
    assert_eq!(program.modules[0].events.len(), 1);
    assert!(matches!(
        program.modules[0].events[0].event,
        sand::advanced::compiler::PlayerEvent::AdvancementCompleted { .. }
    ));
    let program_json = serde_json::to_vec(&program).unwrap();
    let decoded = Compiler::decode(&program_json, &Default::default()).unwrap();
    assert_eq!(
        Compiler::compile(&decoded).unwrap().resources,
        pack.resources
    );
}

#[test]
fn event_composition_rejects_cycles_payloads_and_manual_dispatch() {
    for (old, new, expected) in [
        ("#[after(Both)]", "#[after(Nested)]", "event cycle"),
        (
            "#[after_all(Opened, Crossed)]",
            "#[after_all(Opened, Opened)]",
            "distinct parents",
        ),
        ("ticks = 3", "ticks = 0", "event window"),
        (
            "event Both;",
            "event Both(value: number);",
            "cannot declare a payload",
        ),
        (
            "event Accepted(parcel: Parcel);",
            "event Accepted(parcel: string);",
            "payload must match its parent types and order",
        ),
        (
            "#[payload(Delivered)]",
            "#[payload(Opened)]",
            "payload source must be a required current-cycle parent",
        ),
        (
            "#[after_any(Delivered, Replaced)]",
            "#[after_any(Delivered, Opened)]",
            "payload must match its parent types and order",
        ),
        (
            "emit Opened();",
            "emit Either();",
            "dispatched by its occurrence clause",
        ),
        ("pub fn open()", "#[load] fn open()", "needs a player"),
    ] {
        let errors = errors(&analyze_one(&SOURCE.replacen(old, new, 1)));
        assert!(
            errors.iter().any(|error| error.contains(expected)),
            "{errors:?}"
        );
    }
}
