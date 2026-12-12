#!/usr/bin/env python3
"""Regenerate the screenshots used by the website (docs/screenshots/)."""
import os
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bootscope_vm import BootScopeVM, click, drag  # noqa: E402

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "docs", "screenshots")


def main():
    os.makedirs(OUT, exist_ok=True)
    disk = os.path.join(tempfile.mkdtemp(), "disk.img")
    with open(disk, "wb") as f:
        f.truncate(8 * 1024 * 1024)
    vm = BootScopeVM(disk=disk)
    vm.wait_ready()
    time.sleep(1.5)  # let the status bar draw
    vm.screenshot(os.path.join(OUT, "boot.png"))

    vm.run("clear")
    vm.run("thread start counter")
    vm.run("thread start hog")
    for cmd in ("run hello", "run count", "run evil"):
        vm.run(cmd)
    time.sleep(3.5)
    vm.run("threads")
    vm.screenshot(os.path.join(OUT, "processes.png"))

    vm.run("clear")
    vm.run("mkdir labs")
    vm.run("write labs/notes.txt Files here are saved to the data disk.")
    vm.run("vm demo")
    vm.run("tree")
    vm.screenshot(os.path.join(OUT, "memory-files.png"))

    vm.run("thread start primes")
    vm.type("desktop\n")
    vm.wait_for("DESKTOP STARTED", 30)
    time.sleep(1)
    click(vm, 56, 314)  # Paint
    ox, oy = 171 + 10, 109 + 40  # third window: client (171,109) + canvas offset
    colors = [(1, [(40, 250), (120, 60), (200, 250)]), (4, [(240, 250), (240, 60), (330, 150), (240, 150)]),
              (3, [(370, 250), (370, 60), (450, 60)]), (5, [(370, 150), (430, 150)])]
    for color, points in colors:
        click(vm, 181 + color * 30 + 10, 109 + 16)
        for a, b in zip(points, points[1:]):
            drag(vm, (ox + a[0], oy + a[1]), (ox + b[0], oy + b[1]), steps=6)
    drag(vm, (300, 95), (720, 250))  # move Paint right
    click(vm, 56, 134)  # Monitor to the front
    time.sleep(6)       # let the CPU graph fill a little
    vm.screenshot(os.path.join(OUT, "desktop.png"))
    vm.close()
    print("Screenshots written to", os.path.abspath(OUT))


if __name__ == "__main__":
    main()
