#!/usr/bin/env python3
"""Exercise source-line breakpoints and live stepping through the Sand CLI."""

import argparse
import json
import os
from pathlib import Path
import queue
import re
import secrets
import subprocess
import threading
import time

from mc_validation.local_rcon_server import write_properties
from validate_world_gameplay import WorldGameplayHarness
from vanilla_reload_harness import ValidationFailure


SOURCE = """#![pack(namespace = "line_debug", minecraft = "26.2")]
global state Journal { value: number }
fn probe(value: number) {
    let local = value;
    Journal.value = echo(local);
    Journal.value += 1;
}
pub fn reset() { Journal.value = 0; }
pub fn entity_run() {
    let local = 73;
    Journal.value = local;
}
pub fn run() { probe(41); }
pub fn run_later() { probe(52); }
fn echo(value: number) -> number {
    return value;
}
pub fn delayed_probe() {
    wait(4, server = true);
    Journal.value += 10;
}
pub fn independent() {
    Journal.value += 100;
}
"""
SERVER_BREAKPOINTS = ["pack.sand:5", "pack.sand:6", "pack.sand:16",
                      "pack.sand:19", "pack.sand:20", "pack.sand:23"]
BREAKPOINTS = [
    *(argument for site in SERVER_BREAKPOINTS for argument in ("--break-at-server", site)),
    "--break-at", "pack.sand:11",
    "--break-file", "pack.sand",
]


class DebugProtocol:
    def __init__(self, process):
        self.process = process
        self.sequence = 0
        self.messages = queue.Queue()
        self.backlog = []
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        try:
            while header := self.process.stdout.readline():
                length = int(header.removeprefix(b"Content-Length: ").strip())
                self.process.stdout.readline()
                self.messages.put(json.loads(self.process.stdout.read(length)))
        finally:
            self.messages.put(None)

    def receive(self, predicate):
        deadline = time.monotonic() + 15
        while True:
            for index, message in enumerate(self.backlog):
                if predicate(message):
                    return self.backlog.pop(index)
            try:
                message = self.messages.get(timeout=max(0, deadline - time.monotonic()))
            except queue.Empty as error:
                raise ValidationFailure("debug adapter", f"missing reply: {self.backlog}") from error
            if message is None:
                raise ValidationFailure("debug adapter", f"adapter exited: {self.backlog}")
            self.backlog.append(message)

    def send(self, command, arguments=None):
        self.sequence += 1
        data = json.dumps({
            "type": "request", "seq": self.sequence, "command": command,
            "arguments": arguments or {},
        }).encode()
        self.process.stdin.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
        self.process.stdin.flush()
        return self.sequence

    def response(self, sequence):
        message = self.receive(lambda value: value.get("request_seq") == sequence)
        if not message["success"]:
            raise ValidationFailure("debug adapter", str(message))
        return message["body"]

    def request(self, command, arguments=None):
        return self.response(self.send(command, arguments))

    def event(self, name):
        return self.receive(lambda message: message.get("event") == name)["body"]


class DebuggerHarness(WorldGameplayHarness):
    def prepare(self):
        super().prepare()
        self.rcon_port = self._available_port()
        self.password = secrets.token_hex(20)
        (self.server / "server.properties").chmod(0o600)
        write_properties(self.server, self.port, self.rcon_port, self.password)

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

    def journal_score(self):
        result = self.cli("inspect", "line_debug:journal")
        match = re.search(r"^value\t(\S+) has (-?\d+) \[(\S+)\]$", result, flags=re.MULTILINE)
        if match is None:
            raise ValidationFailure("debugger", f"could not read Journal.value: {result}")
        return match[1], int(match[2]), match[3]

    def wait_value(self, expected, read_value=None):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            value = self.journal_score()[1] if read_value is None else read_value()
            if value == expected:
                return
            time.sleep(0.1)
        raise ValidationFailure("debugger", f"Journal.value did not reach {expected}")

    def run_client(self):
        self.cli("breakpoint", "pack.sand:5", *BREAKPOINTS)
        start = len(self.lines)
        self.send("function line_debug:run")
        self.send("say __SAND_DEBUG_INVOKED__")
        self.wait_for(self.marker_pattern("__SAND_DEBUG_INVOKED__"), "debugger-function", start)
        if self.journal_score()[1] != 0:
            raise ValidationFailure("debugger", "first statement ran while its breakpoint was armed")
        self.cli("step", "5", "pack.sand:6", *BREAKPOINTS)
        self.wait_value(41)
        self.cli("breakpoint", "6", "--resume", *BREAKPOINTS)
        self.wait_value(42)
        self.send("function line_debug:reset")
        self.wait_value(0)
        self.check_editor_protocol()

    def check_editor_protocol(self):
        holder, _, objective = self.journal_score()
        score = re.compile(rf"{re.escape(holder)} has (-?\d+) \[{re.escape(objective)}\]$")

        def read_value():
            # Vanilla shares one response buffer across RCON clients. Use the
            # server console for assertions while the adapter polls over RCON.
            start = len(self.lines)
            self.send(f"scoreboard players get {holder} {objective}")
            index = self.wait_for(score, "debugger-journal", start)
            return int(score.search(self.lines[index])[1])

        def wait_value(expected):
            self.wait_value(expected, read_value)

        with (self.output / "debug-adapter.log").open("wb") as log:
            process = subprocess.Popen(
                [self.args.binary, "lang", "debug-adapter"],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log,
                env={**os.environ, "SAND_RCON_PASSWORD": self.password},
            )
            try:
                dap = DebugProtocol(process)
                dap.request("initialize")
                attach = dap.send("attach", {
                    "package": str(self.args.source), "rconPort": self.rcon_port,
                    "breakAtServer": SERVER_BREAKPOINTS,
                    "breakAt": ["pack.sand:11"],
                    "breakFiles": ["pack.sand"],
                })
                dap.event("initialized")
                file_breakpoint = dap.request("setBreakpoints", {
                    "source": {"path": str(self.args.source)},
                    "breakpoints": [{"line": 4}],
                })
                if not file_breakpoint["breakpoints"][0]["verified"]:
                    raise ValidationFailure("debug adapter", "expected an eligible line from --break-file")
                reply = dap.request("setBreakpoints", {
                    "source": {"path": str(self.args.source)},
                    "breakpoints": [{"line": 5}, {"line": 3}],
                })
                if [point["verified"] for point in reply["breakpoints"]] != [True, False]:
                    raise ValidationFailure("debug adapter", f"unexpected breakpoint verification: {reply}")
                dap.request("configurationDone")
                dap.response(attach)
                self.send("function line_debug:run")
                self.wait_stop(dap, 5)
                scopes = dap.request("scopes", {"frameId": 1})["scopes"]
                variables = dap.request("variables", {"variablesReference": scopes[0]["variablesReference"]})["variables"]
                if not any(item["name"] == "local" and item["value"] == "41" for item in variables):
                    raise ValidationFailure("debug adapter", f"expected retained local = 41, got {variables}")
                wait_value(0)
                dap.request("next", {"threadId": 1})
                dap.event("continued")
                self.wait_stop(dap, 6)
                wait_value(41)
                dap.request("continue", {"threadId": 1})
                wait_value(42)
                self.send("function line_debug:run")
                first = self.wait_stop(dap, 5)
                self.send("function line_debug:run_later")
                second = self.wait_stop(dap, 5)
                scopes = dap.request("scopes", {"frameId": 1})["scopes"]
                invocations = {}
                for scope in scopes:
                    variables = dap.request("variables", {"variablesReference": scope["variablesReference"]})["variables"]
                    invocations.update(
                        (item["value"], scope["variablesReference"])
                        for item in variables if item["name"] == "local"
                    )
                if invocations != {"41": first, "52": second} or first == second:
                    raise ValidationFailure("debug adapter", f"expected two server invocations, got {invocations}")
                thread_ids = {thread["id"] for thread in dap.request("threads")["threads"]}
                if not set(invocations.values()).issubset(thread_ids):
                    raise ValidationFailure("debug adapter", f"missing invocation threads: {thread_ids}")
                dap.request("next", {"threadId": invocations["41"], "singleThread": True})
                stepped = self.wait_stop(dap, 6)
                wait_value(41)
                dap.request("continue", {"threadId": stepped, "singleThread": True})
                wait_value(42)
                remaining = dap.request("scopes", {"frameId": 1})["scopes"]
                if [scope["variablesReference"] for scope in remaining] != [invocations["52"]]:
                    raise ValidationFailure("debug adapter", f"unexpected remaining invocation: {remaining}")
                dap.request("continue", {"threadId": invocations["52"], "singleThread": True})
                wait_value(53)
                self.send("function line_debug:reset")
                wait_value(0)
                self.send("function line_debug:run")
                self.wait_stop(dap, 5)
                dap.request("stepIn", {"threadId": 1})
                invocation = self.wait_stop(dap, 16)
                wait_value(0)
                frames = dap.request("stackTrace", {"threadId": invocation})["stackFrames"]
                if len(frames) != 2 or frames[1]["name"] != "probe" or frames[1]["line"] != 5:
                    raise ValidationFailure("debug adapter", f"expected retained call site: {frames}")
                dap.request("stepOut", {"threadId": invocation, "singleThread": True})
                self.wait_stop(dap, 6)
                wait_value(41)
                dap.request("continue", {"threadId": 1})
                wait_value(42)
                self.send("function line_debug:reset")
                wait_value(0)
                self.load_test_chunk("minecraft:overworld")
                dap.request("setBreakpoints", {
                    "source": {"path": str(self.args.source)},
                    "breakpoints": [{"line": 11}],
                })
                self.send('summon minecraft:marker 0 80 0 {Tags:["sand_debugger_probe"]}')
                self.send('summon minecraft:marker 1 80 0 {Tags:["sand_debugger_probe"]}')
                self.send("execute as @e[type=minecraft:marker,tag=sand_debugger_probe] at @s run function line_debug:entity_run")
                first = self.wait_stop(dap, 11)
                second = self.wait_stop(dap, 11)
                scopes = dap.request("scopes", {"frameId": 1})["scopes"]
                if first == second or {scope["variablesReference"] for scope in scopes} != {first, second}:
                    raise ValidationFailure("debug adapter", f"expected two entity frame scopes, got {scopes}")
                variables = dap.request("variables", {"variablesReference": scopes[0]["variablesReference"]})["variables"]
                if not any(item["name"] == "local" and item["value"] == "73" for item in variables):
                    raise ValidationFailure("debug adapter", f"expected entity local = 73, got {variables}")
                wait_value(0)
                dap.request("continue", {"threadId": scopes[0]["variablesReference"], "singleThread": True})
                wait_value(73)
                self.send("function line_debug:reset")
                wait_value(0)
                dap.request("continue", {"threadId": scopes[1]["variablesReference"], "singleThread": True})
                wait_value(73)
                self.send("function line_debug:reset")
                wait_value(0)
                dap.request("setBreakpoints", {
                    "source": {"path": str(self.args.source)},
                    "breakpoints": [{"line": 19}],
                })
                self.send("function line_debug:delayed_probe")
                delayed = self.wait_stop(dap, 19)
                self.send("tick freeze")
                dap.request("stepIn", {"threadId": delayed, "singleThread": True})
                self.send("function line_debug:independent")
                wait_value(100)
                self.send("tick unfreeze")
                after_wait = self.wait_stop(dap, 20)
                wait_value(100)
                dap.request("continue", {"threadId": after_wait, "singleThread": True})
                wait_value(110)
                dap.request("disconnect")
                dap.event("terminated")
                if process.wait(timeout=10) != 0:
                    raise ValidationFailure("debug adapter", "adapter failed to disconnect cleanly")
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=5)

    def wait_stop(self, dap, line):
        thread = dap.event("stopped")["threadId"]
        frames = dap.request("stackTrace", {"threadId": thread})["stackFrames"]
        if not frames or frames[0]["line"] != line or frames[0]["source"]["path"] != str(self.args.source):
            raise ValidationFailure("debug adapter", f"thread {thread}: expected {self.args.source}:{line}, got {frames}")
        return thread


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
    finally:
        (harness.server / "server.properties").unlink(missing_ok=True)
    print(f"PASSED: source-line breakpoints and stepping through the CLI and debug adapter; log: {harness.log_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
