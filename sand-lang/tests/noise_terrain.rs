mod support;

use sand::advanced::compiler::Compiler;
use serde_json::Value;
use support::*;

const SOURCE: &str = include_str!("fixtures/noise_terrain.sand");

#[test]
fn authored_density_and_noise_generate_native_resources_for_each_target() {
    for version in ["26.2", "26.3"] {
        let analysis = analyze_one(&SOURCE.replace("26.2", version));
        let pack = compile(&analysis);
        let resource = |path| -> Value {
            serde_json::from_slice(&pack.resources[&format!("data/noise_terrain/{path}.json")])
                .unwrap()
        };
        let noise = resource("worldgen/noise/ripple");
        let ground = resource("worldgen/density_function/ground");
        let ripple = resource("worldgen/density_function/gentle_ripple");
        let terrain = resource("worldgen/noise_settings/quartz_hills");
        assert_eq!(ripple["input"]["noise"], "noise_terrain:ripple");
        assert_eq!(
            terrain["noise_router"]["final_density"],
            "noise_terrain:ground"
        );
        assert_eq!(
            resource("dimension/hills")["generator"]["settings"],
            "noise_terrain:quartz_hills"
        );
        let climate = &resource("dimension/climate_hills")["generator"]["biome_source"];
        assert_eq!(climate["type"], "minecraft:multi_noise");
        assert_eq!(climate["biomes"][1]["biome"], "noise_terrain:layered_grove");
        assert_eq!(
            climate["biomes"][1]["parameters"]["temperature"],
            serde_json::json!([0.0, 2.0])
        );
        let layered = resource("worldgen/noise_settings/layered_hills");
        let rule = if version == "26.2" {
            "surface_rule"
        } else {
            "material_rule"
        };
        let entries = layered[rule]["sequence"].as_array().unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(
            entries[0]["if_true"]["biome_is"],
            "noise_terrain:layered_grove"
        );
        assert_eq!(entries[1]["if_true"]["anchor"]["absolute"], 8);
        let shelf = resource("worldgen/noise_settings/shelf_terrain");
        let shelf = shelf[rule]["sequence"].as_array().unwrap();
        assert_eq!(shelf[0]["if_true"]["noise"], "noise_terrain:ripple");
        assert_eq!(shelf[0]["then_run"]["if_true"]["offset"], 0);
        assert_eq!(shelf[1]["if_true"]["offset"], 2);
        assert_eq!(
            resource("worldgen/biome/quartz_grove")["carvers"],
            serde_json::json!(["noise_terrain:shallow_caves"])
        );
        let carver = if version == "26.2" {
            resource("worldgen/configured_carver/shallow_caves")["config"].clone()
        } else {
            resource("worldgen/carver/shallow_caves")
        };
        assert_eq!(carver["probability"], 0.4);
        assert_eq!(carver["y"]["max_inclusive"]["absolute"], 16);
        let (disk, blob) = if version == "26.2" {
            (
                resource("worldgen/configured_feature/quartz_deposit")["config"].clone(),
                resource("worldgen/configured_feature/moss_outcrop")["config"].clone(),
            )
        } else {
            (
                resource("worldgen/feature/quartz_deposit"),
                resource("worldgen/feature/moss_outcrop"),
            )
        };
        assert_eq!(disk["target"]["blocks"][0], "minecraft:stone");
        assert_eq!(disk["radius"], 3);
        assert_eq!(blob["can_place_on"]["blocks"][0], "minecraft:quartz_block");
        if version == "26.2" {
            assert_eq!(noise["firstOctave"], -7);
            assert_eq!(noise["amplitudes"][1], 0.5);
            assert_eq!(ground["argument1"]["type"], "minecraft:y_clamped_gradient");
            assert_eq!(ground["argument2"], "noise_terrain:gentle_ripple");
            assert_eq!(
                terrain["surface_rule"]["result_state"]["Name"],
                "minecraft:quartz_block"
            );
        } else {
            assert_eq!(noise["base_octave"], -7);
            assert_eq!(noise["amplitude_modifiers"][1], 0.5);
            assert_eq!(ground["left"]["type"], "minecraft:gradient");
            assert_eq!(ground["right"], "noise_terrain:gentle_ripple");
            assert_eq!(
                terrain["material_rule"]["result_state"]["id"],
                "minecraft:quartz_block"
            );
        }
        let encoded = serde_json::to_vec(&analysis.program.unwrap()).unwrap();
        let decoded = Compiler::decode(&encoded, &Default::default()).unwrap();
        assert_eq!(
            Compiler::compile(&decoded).unwrap().resources,
            pack.resources
        );
    }
}

#[test]
fn reports_invalid_terrain_and_density_at_the_declaration() {
    for (before, after, expected) in [
        ("height: 64", "height: 63", "multiples of 16"),
        (
            "source: Ripple",
            "source: Ground",
            "expected an authored noise name",
        ),
        ("from_y: 12", "from_y: 48", "from_y must not exceed"),
        (
            "temperature: { abs: GentleRipple }",
            "typo: 0",
            "has no field `typo`",
        ),
        ("min: -0.1", "imin: -0.1", "needs `min`"),
        (
            "temperature: [0, 2]",
            "temperature: [2, 0]",
            "ordered endpoints",
        ),
        (
            "temperature: -1",
            "offset: 2",
            "climate offset must be in 0..=1",
        ),
        (
            "        GentleRipple,",
            "        Ground,",
            "depends on a cycle",
        ),
    ] {
        let errors = analyze_one(&SOURCE.replacen(before, after, 1))
            .compile()
            .unwrap_err();
        assert!(
            errors.iter().any(|error| error.message.contains(expected)),
            "{expected}: {errors:?}"
        );
    }
}
