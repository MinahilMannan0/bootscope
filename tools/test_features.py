#!/usr/bin/env python3
"""Automated feature tests: boot BootScope headless, use every major feature,
and check the results. Runs in CI after `cargo build`.

    python3 tools/test_features.py [--screenshots DIR]
"""
import argparse
import os
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bootscope_vm import BootScopeVM, click  # noqa: E402

failures = []


def check(name, ok, detail=""):
    print(f"  [{'PASS' if ok else 'FAIL'}] {name}")
    if not ok:
        failures.append(name)
        if detail:
            print("        " + detail.replace("\n", "\n        ")[:800])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--screenshots", help="save screenshots of each demo here")
    args = parser.parse_args()
    shots = args.screenshots
    if shots:
        os.makedirs(shots, exist_ok=True)

    disk = os.path.join(tempfile.mkdtemp(), "disk.img")
    with open(disk, "wb") as f:
        f.truncate(8 * 1024 * 1024)

    print("Boot 1 (with a fresh data disk)")
    vm = BootScopeVM(disk=disk)
    vm.wait_ready()
    text = vm.text()
    check("boots to the shell", "BOOTSCOPE READY" in text)
    check("data disk detected and formatted", "Empty disk formatted with BSFS" in text, text[-1500:])
    check("mouse found", "mouse ready on IRQ 12" in text)
    if shots:
        vm.screenshot(os.path.join(shots, "boot.png"))

    out = vm.run("vm demo")
    check("paging: map, use and unmap a page", "Hello from a freshly mapped page!" in out and "after unmap" in out, out)
    out = vm.run("thread start counter")
    check("start a kernel thread", "Started thread" in out, out)
    vm.run("thread start hog")
    time.sleep(1.5)
    out = vm.run("threads")
    check("preemption: shell answers while 'hog' spins", "hog" in out and "counter" in out, out)
    vm.run("run hello")
    vm.run("run evil")
    vm.run("run priv")
    time.sleep(1.5)
    text = vm.text()
    check("user program prints via a system call", "Hello from ring 3!" in text)
    check("kernel-memory read killed by the MMU", "[" in text and "evil] killed by the CPU: page fault: protection violation" in text)
    check("privileged instruction killed", "priv] killed by the CPU: general protection fault" in text)
    if shots:
        vm.run("clear")
        vm.run("run hello")
        vm.run("run count")
        vm.run("run evil")
        time.sleep(3.5)
        vm.run("threads")
        vm.screenshot(os.path.join(shots, "processes.png"))
    out = vm.run("mkdir labs")
    vm.run("write labs/notes.txt saved to disk")
    out = vm.run("tree")
    check("directories", "labs/" in out and "notes.txt" in out, out)
    if shots:
        vm.run("clear")
        vm.run("vm demo")
        vm.run("tree")
        vm.screenshot(os.path.join(shots, "memory-files.png"))

    vm.type("desktop\n")
    vm.wait_for("DESKTOP STARTED", 30)
    time.sleep(1)
    click(vm, 56, 224)   # Files icon
    click(vm, 56, 314)   # Paint icon
    time.sleep(1)
    path = vm.screenshot(os.path.join(shots or tempfile.mkdtemp(), "desktop.png"))
    check("desktop draws a frame", os.path.getsize(path) > 20000)
    vm.key("esc")
    vm.wait_for("DESKTOP CLOSED", 15)
    check("desktop exits with Esc", True)
    vm.close()

    print("Boot 2 (same disk)")
    vm = BootScopeVM(disk=disk)
    vm.wait_ready()
    check("file system loaded from disk", "File system loaded from disk" in vm.text())
    out = vm.run("cat labs/notes.txt")
    check("files survive a reboot", "saved to disk" in out, out)
    vm.close()

    print(f"\n{len(failures)} failure(s)" if failures else "\nALL FEATURE TESTS PASSED")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
