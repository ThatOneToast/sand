#!/usr/bin/env python3
"""Connect one fixture player for the authored Sand test runner."""
import os
from pathlib import Path
import sys

version = os.environ["SAND_TEST_MINECRAFT"].split(".")[:2]
protocol = {("26", "2"): "776", ("26", "3"): "777"}[tuple(version)]
client = Path(__file__).with_name("minimal_join_client.py")
arguments = [
    sys.executable,
    str(client),
    os.environ["SAND_TEST_HOST"],
    os.environ["SAND_TEST_PORT"],
    protocol,
    os.environ["SAND_TEST_PLAYER"],
    "3600",
]
if control := os.environ.get("SAND_TEST_CONTROL"):
    arguments.extend(["--control-dir", control])
os.execv(sys.executable, arguments)
