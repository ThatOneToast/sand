#!/usr/bin/env python3
"""Generate a custom dimension and check authored terrain on a vanilla server."""

import argparse
from pathlib import Path
import subprocess

from validate_world_gameplay import WorldGameplayHarness
from vanilla_reload_harness import ValidationFailure


class TerrainHarness(WorldGameplayHarness):
    def run_client(self):
        dimension = "noise_terrain:hills"
        self.load_test_chunk(dimension)
        self.check("TERRAIN_SOLID", f"in {dimension} if block 0 10 0 minecraft:quartz_block")
        self.check("TERRAIN_SKY", f"in {dimension} if block 0 48 0 minecraft:air")
        climate = "noise_terrain:climate_hills"
        self.load_test_chunk(climate)
        self.check("CLIMATE_BIOME", f"in {climate} if biome 0 10 0 noise_terrain:layered_grove")
        self.check("CLIMATE_SURFACE", f"in {climate} if block 0 10 0 minecraft:gold_block")
        self.check("HEIGHT_SURFACE", f"in {climate} if block 0 20 0 minecraft:copper_block")
        self.check("SURFACE_FALLBACK", f"in {climate} if block 0 4 0 minecraft:quartz_block")
        shelf = "noise_terrain:shelf"
        self.load_test_chunk(shelf)
        self.check("NOISE_ON_FLOOR", f"in {shelf} if block 0 21 0 minecraft:gold_block")
        self.check("FLOOR_DEPTH", f"in {shelf} if block 0 19 0 minecraft:copper_block")
        self.check("FLOOR_FALLBACK", f"in {shelf} if block 0 18 0 minecraft:quartz_block")
        self.check("CEILING_DEPTH", f"in {shelf} if block 0 7 0 minecraft:diamond_block")
        self.check("CEILING_FALLBACK", f"in {shelf} if block 0 8 0 minecraft:quartz_block")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--jar", type=Path, required=True)
    parser.add_argument("--version", choices=["26.2", "26.3"], required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--java", default="java")
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    fixture = Path(__file__).resolve().parents[1] / "sand-lang/tests/fixtures/noise_terrain.sand"
    source = root / "pack.sand"
    source.write_text(fixture.read_text().replace('minecraft = "26.2"', f'minecraft = "{args.version}"'))
    pack = root / "pack"
    subprocess.run(
        [str(args.binary.resolve()), "lang", "build", str(source), "--output", str(pack)],
        check=True,
        timeout=60,
    )
    harness = TerrainHarness(argparse.Namespace(
        version=args.version, pack=str(pack), jar=args.jar.resolve(),
        output=str(root / "logs"), java=args.java, timeout=120, op_player=None, client_command=None,
    ))
    try:
        harness.run()
    except ValidationFailure as error:
        print(f"FAILED: {error.phase}: {error}\nlog: {harness.log_path}")
        return 1
    print(f"PASSED: custom Sand terrain on vanilla {args.version}; log: {harness.log_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
