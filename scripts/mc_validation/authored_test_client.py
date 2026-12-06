#!/usr/bin/env python3
"""Connect one passive fixture player for the authored Sand test runner."""
import os
from pathlib import Path
import sys

version = os.environ["SAND_TEST_MINECRAFT"].split(".")[:2]
protocol = {("26", "2"): "776", ("26", "3"): "777"}[tuple(version)]
client = Path(__file__).with_name("minimal_join_client.py")
os.execv(sys.executable, [
    sys.executable,
    str(client),
    os.environ["SAND_TEST_HOST"],
    os.environ["SAND_TEST_PORT"],
    protocol,
    os.environ["SAND_TEST_PLAYER"],
    "3600",
])
