#!/usr/bin/env python3
"""Check same-cycle and temporal Sand events with two vanilla players."""

import argparse
from pathlib import Path
import subprocess
import time

from player_validation_harness import PlayerHarness
from vanilla_reload_harness import RELOAD_COMPLETE, RELOAD_START, ValidationFailure


class EventHarness(PlayerHarness):
    def call(self, player, function):
        return f"execute as {player} at @s run function event_composition:{function}"

    def assert_event(self, player, function):
        marker = f"[{player}] __SAND_EVENT_{function.upper()}__"
        done = f"__SAND_EVENT_{player}_{function}_DONE__"
        start = len(self.lines)
        self.send(self.call(player, function))
        self.send(f"say {done}")
        end = self.wait_for(self.marker_pattern(done), "event", start)
        if not any(line.endswith(marker) for line in self.lines[start:end]):
            raise ValidationFailure("event", f"{player} failed the {function} assertion")

    def advance(self, ticks):
        self.send("execute store result score #target event_clock run time query gametime")
        self.send(f"scoreboard players add #target event_clock {ticks}")
        self.send(f"tick step {ticks}")
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            self.send("execute store result score #current event_clock run time query gametime")
            if self.passed("STEP", "execute if score #current event_clock = #target event_clock run say __SAND_WORLD_STEP_OK__"):
                return
            time.sleep(0.05)
        raise ValidationFailure("event", f"could not advance the frozen server by {ticks} ticks")

    def run_client(self):
        with self.clients():
            alpha, beta = self.players
            self.send("scoreboard objectives add event_clock dummy")
            self.send("tick freeze")
            self.send(self.call(alpha, "open"))
            self.send(self.call(beta, "cross"))
            self.advance(1)
            self.assert_event(alpha, "first")
            self.assert_event(beta, "first")

            self.send(self.call(alpha, "open_and_cross"))
            self.advance(1)
            self.assert_event(alpha, "second")
            self.assert_event(beta, "first")

            self.send(self.call(alpha, "finish"))
            self.send(self.call(beta, "finish"))
            self.advance(1)
            self.assert_event(alpha, "recent")
            self.assert_event(beta, "first")

            self.advance(3)
            self.send(self.call(alpha, "finish"))
            self.advance(1)
            self.assert_event(alpha, "recent")

            self.send(f"advancement grant {alpha} only event_composition:route_badge")
            self.advance(1)
            self.assert_event(alpha, "native_hit")
            self.assert_event(beta, "native_miss")
            self.send(self.call(alpha, "parcel_a"))
            self.send(self.call(beta, "parcel_b"))
            start = len(self.lines)
            self.send("reload")
            self.send(f"say {RELOAD_COMPLETE}")
            reloading = self.wait_for(RELOAD_START, "payload-reload", start)
            self.wait_for(self.marker_pattern(RELOAD_COMPLETE), "payload-reload", reloading + 1)
            self.advance(1)
            self.assert_event(alpha, "check_parcel_a")
            self.assert_event(beta, "check_no_parcel")
            self.send(self.call(beta, "parcel_b_ready"))
            self.advance(1)
            self.assert_event(alpha, "check_parcel_a")
            self.assert_event(beta, "check_parcel_b")
            for player in (alpha, beta):
                self.send(self.call(player, "finish"))
            self.advance(1)
            self.assert_event(alpha, "history_a")
            self.assert_event(beta, "history_b")
            self.advance(3)
            for player in (alpha, beta):
                self.send(self.call(player, "finish"))
            self.advance(1)
            self.assert_event(alpha, "history_a")
            self.assert_event(beta, "history_b")
            self.send("tick unfreeze")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--jar", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--java", default="java")
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    fixture = Path(__file__).resolve().parents[1] / "sand-lang/tests/fixtures/event_composition.sand"
    pack = root / "pack"
    subprocess.run(
        [str(args.binary.resolve()), "lang", "build", str(fixture), "--output", str(pack)],
        check=True,
        timeout=60,
    )
    harness = EventHarness(argparse.Namespace(
        version="26.2", pack=str(pack), jar=args.jar.resolve(), output=str(root / "logs"),
        java=args.java, timeout=120, op_player=None, client_command=None,
    ))
    try:
        harness.run()
    except ValidationFailure as error:
        print(f"FAILED: {error.phase}: {error}\nlog: {harness.log_path}")
        return 1
    print(f"PASSED: player-owned event correlation on vanilla 26.2; log: {harness.log_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
