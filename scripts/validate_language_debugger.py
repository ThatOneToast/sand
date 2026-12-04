#!/usr/bin/env python3
"""Exercise source-line breakpoints and live stepping through the Sand CLI."""

import argparse
import os
from pathlib import Path
import re
import secrets
import subprocess
import time

from validate_world_gameplay import WorldGameplayHarness
from vanilla_reload_harness import ValidationFailure


SOURCE = """#![pack(namespace = "line_debug", minecraft = "26.2")]
global state Journal { value: number }
pub fn run() {
    let local = 41;
    Journal.value = local;
    Journal.value += 1;
}
"""
BREAKPOINTS = ["--break-at-server", "pack.sand:5", "--break-at-server", "pack.sand:6"]


class DebuggerHarness(WorldGameplayHarness):
    def prepare(self):
        super().prepare()
        self.rcon_port = self._available_port()
        self.password = secrets.token_hex(20)
        with (self.server / "server.properties").open("a", encoding="utf-8") as properties:
            properties.write(
                f"enable-rcon=true\nrcon.port={self.rcon_port}\nrcon.password={self.password}\n"
            )

    def cli(self, *args):
        result = subprocess.run(
            [self.args.binary, "lang", *args, str(self.args.source), "--rcon-port", str(self.rcon_port)],
            env={**os.environ, "SAND_RCON_PASSWORD": self.password},
            capture_output=True,
            text=True,
            timeout=15,
        )
        if result.returncode:
            raise ValidationFailure("debugger", result.stderr.strip())
        return result.stdout

    def value(self):
        result = self.cli("inspect", "line_debug:journal")
        match = re.search(r"^value\t.* has (-?\d+) \[", result, flags=re.MULTILINE)
        if match is None:
            raise ValidationFailure("debugger", f"could not read Journal.value: {result}")
        return int(match[1])

    def wait_value(self, expected):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if self.value() == expected:
                return
            time.sleep(0.1)
        raise ValidationFailure("debugger", f"Journal.value did not reach {expected}")

    def run_client(self):
        self.cli("breakpoint", "pack.sand:5", *BREAKPOINTS)
        start = len(self.lines)
        self.send("function line_debug:run")
        self.send("say __SAND_DEBUG_INVOKED__")
        self.wait_for(self.marker_pattern("__SAND_DEBUG_INVOKED__"), "debugger-function", start)
        if self.value() != 0:
            raise ValidationFailure("debugger", "first statement ran while its breakpoint was armed")
        self.cli("step", "5", "pack.sand:6", *BREAKPOINTS)
        self.wait_value(41)
        self.cli("breakpoint", "6", "--resume", *BREAKPOINTS)
        self.wait_value(42)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--jar", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--java", default="java")
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    source = root / "pack.sand"
    source.write_text(SOURCE, encoding="utf-8")
    binary = args.binary.resolve()
    pack = root / "pack"
    subprocess.run(
        [str(binary), "lang", "build", str(source), "--output", str(pack), *BREAKPOINTS],
        check=True,
        timeout=60,
    )
    harness = DebuggerHarness(argparse.Namespace(
        version="26.2", pack=str(pack), jar=args.jar.resolve(), source=source, binary=binary,
        output=str(root / "logs"), java=args.java, timeout=120, op_player=None, client_command=None,
    ))
    try:
        harness.run()
    except ValidationFailure as error:
        print(f"FAILED: {error.phase}: {error}\nlog: {harness.log_path}")
        return 1
    print(f"PASSED: live source-line breakpoints and stepping; log: {harness.log_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
