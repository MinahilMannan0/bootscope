#!/usr/bin/env python3
"""Regenerate the screenshots used by the README and the website (docs/screenshots/)."""
import os
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bootscope_vm import BootScopeVM, click, drag, open_app  # noqa: E402

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "docs", "screenshots")


def main():
    os.makedirs(OUT, exist_ok=True)
    disk = os.path.join(tempfile.mkdtemp(), "disk.img")
    with open(disk, "wb") as f:
        f.truncate(8 * 1024 * 1024)

    def shot(name):
        vm.screenshot(os.path.join(OUT, name))

    vm = BootScopeVM(disk=disk)
    vm.wait_for("Scheduler started")
    shot("boot.png")
    vm.wait_for("DESKTOP STARTED")
    time.sleep(3)
    shot("desktop.png")

    # Activity, with threads competing for the CPU
    vm.key("ctrl-w")
    time.sleep(0.4)
    x, y, w, h = open_app(vm, "Activity")
    drag(vm, (x + 300, y + 18), (590, 96))
    for command in ("thread start counter", "thread start primes", "run count"):
        vm.run_via_serial(command)
    time.sleep(1.5)
    vm.run_via_serial("run evil")
    time.sleep(2)
    shot("activity.png")
    for i in range(1, 5):
        vm.run_via_serial(f"thread kill {i}")
    vm.key("ctrl-w")
    time.sleep(0.4)

    # Light mode
    x, y, w, h = open_app(vm, "Settings")
    click(vm, x + 194 + 90 + 108 + 50, y + 38 + 75)
    click(vm, x + 194 + 226 + 100, y + 38 + 186 + 50)
    drag(vm, (x + 300, y + 18), (420, 90))
    x, y, w, h = open_app(vm, "Calculator")
    vm.type("12.5*8")
    vm.key("ret")
    drag(vm, (x + 140, y + 18), (1010, 150))
    time.sleep(5)
    shot("light.png")

    # Text mode
    vm.key("f12")
    vm.wait_for("DESKTOP CLOSED")
    time.sleep(0.5)
    vm.run("clear")
    for command in ("run hello", "run count", "run evil"):
        vm.run(command)
    time.sleep(3.5)
    vm.run("threads")
    shot("processes.png")
    vm.run("clear")
    vm.run("mkdir labs")
    vm.run("write labs/notes.txt Files here are saved to the data disk.")
    vm.run("vm demo")
    vm.run("tree")
    shot("memory-files.png")
    vm.close()
    print("Screenshots written to", os.path.abspath(OUT))


if __name__ == "__main__":
    main()
