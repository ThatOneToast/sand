#!/usr/bin/env python3
"""Check Sand archetype bindings on live entities on Minecraft 26.2."""

import argparse
from pathlib import Path
import subprocess
import time

from validate_world_gameplay import WorldGameplayHarness
from vanilla_reload_harness import ValidationFailure


class ArchetypeHarness(WorldGameplayHarness):
    def eventually(self, name, condition):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            marker = f"__SAND_WORLD_{name}_OK__"
            if self.passed(name, f"execute {condition} run say {marker}"):
                return
            time.sleep(0.1)
        raise ValidationFailure(name, f"condition did not become true: {condition}")

    def run_client(self):
        self.load_test_chunk("minecraft:overworld")
        # Keep native health changes limited to those the test triggers.
        self.send("gamerule minecraft:advance_time false")
        self.send("time set midnight")
        for name, x in [("binding_a", 0), ("binding_b", 2)]:
            self.send(f'summon minecraft:armor_stand {x} 120 0 {{Tags:["{name}"],NoGravity:0b}}')
            self.send(f"execute as @e[tag={name},limit=1] run function archetype_bindings:attach")
        self.check("TAG", "if entity @e[tag=binding_a,tag=sentinel_bound]")
        self.check("NATIVE", "if data entity @e[tag=binding_a,limit=1] {NoGravity:1b}")

        self.send("execute as @e[tag=binding_a,limit=1] run function archetype_bindings:charge")
        self.eventually("CHARGED", "if entity @e[tag=binding_a,tag=sentinel_charged]")
        self.check("OTHER", "if entity @e[tag=binding_b,tag=sentinel_bound,tag=!sentinel_charged]")
        self.send("execute as @e[tag=binding_a,limit=1] run function archetype_bindings:discharge")
        self.eventually("DISCHARGED", "if entity @e[tag=binding_a,tag=!sentinel_charged]")

        self.send("execute as @e[tag=binding_a,limit=1] run function archetype_bindings:release")
        self.check("RELEASED_TAG", "if entity @e[tag=binding_a,tag=!sentinel_bound]")
        self.check("RELEASED_NATIVE", "unless data entity @e[tag=binding_a,limit=1] {NoGravity:1b}")
        self.check("OTHER_KEPT", "if data entity @e[tag=binding_b,limit=1] {NoGravity:1b}")

        for name, x in [("guard_a", 0), ("guard_b", 2)]:
            self.send(f'summon minecraft:zombie {x} 120 0 {{Tags:["{name}"],NoAI:1b,NoGravity:1b}}')
            self.send(f"execute as @e[tag={name},limit=1] run function archetype_bindings:attach_guard")
        self.send("scoreboard objectives add archetype_probe dummy")
        self.send("execute as @e[tag=guard_a,limit=1] run function archetype_bindings:upgrade_guard")
        self.eventually(
            "GUARD_REFRESH", "if entity @e[tag=guard_a,nbt={attributes:[{id:\"minecraft:max_health\",base:48.0d}]}]"
        )
        for name, health, speed in [("guard_a", 48, 250), ("guard_b", 32, 125)]:
            self.send(
                f"execute store result score #health archetype_probe run attribute "
                f"@e[tag={name},limit=1] minecraft:max_health base get"
            )
            self.send(
                f"execute store result score #speed archetype_probe run attribute "
                f"@e[tag={name},limit=1] minecraft:movement_speed base get 1000"
            )
            self.check(
                name.upper(),
                f"if score #health archetype_probe matches {health} "
                f"if score #speed archetype_probe matches {speed}",
            )
        guard_a = "@e[tag=guard_a,limit=1]"
        guard_b = "@e[tag=guard_b,limit=1]"
        self.eventually("GUARD_HELMET", f"if items entity {guard_a} armor.head minecraft:iron_helmet")
        self.check("GUARD_EFFECT", f'if data entity {guard_a} active_effects[{{id:"minecraft:speed"}}]')
        self.check("OTHER_EQUIPMENT", f"unless items entity {guard_b} armor.head *")
        self.check("OTHER_EFFECT", f'unless data entity {guard_b} active_effects[{{id:"minecraft:speed"}}]')
        for target, expected in [(guard_a, 3525), (guard_b, 1250)]:
            self.send(f"execute store result score #current archetype_probe run data get entity {target} Health 100")
            self.check(f"CURRENT_HEALTH_{expected}", f"if score #current archetype_probe matches {expected}")
        self.send(f"damage {guard_a} 4 minecraft:magic")
        time.sleep(0.3)
        self.send(f"execute store result score #current archetype_probe run data get entity {guard_a} Health 100")
        self.check("NATIVE_DAMAGE_PERSISTS", "if score #current archetype_probe matches ..3524")
        self.send(f"execute as {guard_a} run function archetype_bindings:overfill_guard")
        self.eventually("CURRENT_HEALTH_CLAMPED", f"if data entity {guard_a} {{Health:48.0f}}")
        self.send(f"execute as {guard_a} run function archetype_bindings:disarm_guard")
        self.eventually("GUARD_DISARMED", f"unless items entity {guard_a} armor.head *")
        self.check("GUARD_EFFECT_CLEARED", f'unless data entity {guard_a} active_effects[{{id:"minecraft:speed"}}]')
        self.send(f"execute as {guard_a} run function archetype_bindings:upgrade_guard")
        self.eventually("GUARD_REARMED", f"if items entity {guard_a} armor.head minecraft:iron_helmet")
        self.send(f"execute as {guard_a} run function archetype_bindings:release_guard")
        self.check("GUARD_EQUIPMENT_RELEASED", f"unless items entity {guard_a} armor.head *")
        self.check("GUARD_EFFECT_RELEASED", f'unless data entity {guard_a} active_effects[{{id:"minecraft:speed"}}]')
        for kind, tag in [("skeleton", "archer"), ("pig", "herd"), ("sheep", "flock"), ("chicken", "brood")]:
            target = f"@e[tag={tag},limit=1]"
            self.send(f'summon minecraft:{kind} 4 120 0 {{Tags:["{tag}"],NoAI:1b,NoGravity:1b}}')
            self.send(f"execute as {target} run function archetype_bindings:attach_{tag}")
            self.eventually(f"{tag.upper()}_HEALTH", f"if data entity {target} {{Health:12.5f}}")
            self.check(f"{tag.upper()}_EFFECT", f'if data entity {target} active_effects[{{id:"minecraft:speed"}}]')
        archer = "@e[tag=archer,limit=1]"
        self.check("ARCHER_HELMET", f"if items entity {archer} armor.head minecraft:iron_helmet")
        speed = f"attribute {archer} minecraft:movement_speed modifier value get archetype_bindings:test_speed"
        self.send(f"execute store result score #modifier archetype_probe run {speed} 1000")
        self.check("ARCHER_MODIFIER", "if score #modifier archetype_probe matches 125")
        self.send(f"execute as {archer} run function archetype_bindings:upgrade_guard")
        time.sleep(0.2)
        self.send(f"execute store result score #modifier archetype_probe run {speed} 1000")
        self.check("ARCHER_MODIFIER_REFRESHED", "if score #modifier archetype_probe matches 250")
        self.send(f"execute as {archer} run function archetype_bindings:release_archer")
        self.check("ARCHER_HELMET_RELEASED", f"unless items entity {archer} armor.head *")
        self.send(f"execute store success score #modifier archetype_probe run {speed}")
        self.check("ARCHER_MODIFIER_RELEASED", "if score #modifier archetype_probe matches 0")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--jar", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--java", default="java")
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    fixture = Path(__file__).resolve().parents[1] / "sand-lang/tests/fixtures/archetype_bindings.sand"
    pack = root / "pack"
    subprocess.run(
        [str(args.binary.resolve()), "lang", "build", str(fixture), "--output", str(pack)],
        check=True,
        timeout=60,
    )
    harness = ArchetypeHarness(argparse.Namespace(
        version="26.2", pack=str(pack), jar=args.jar.resolve(), output=str(root / "logs"),
        java=args.java, timeout=120, op_player=None, client_command=None,
    ))
    try:
        harness.run()
    except ValidationFailure as error:
        print(f"FAILED: {error.phase}: {error}\nlog: {harness.log_path}")
        return 1
    print(f"PASSED: native archetype bindings on vanilla 26.2; log: {harness.log_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
