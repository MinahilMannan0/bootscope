#!/usr/bin/env python3
"""Automated feature tests: boot BootScope headless, use every major feature,
and check the results. Runs in CI after `cargo build`.

    python3 tools/test_features.py [--screenshots DIR]

Four virtual machines run at the same time: one tests the kernel through the
text shell, one tests the desktop, one tests old hardware (no virtio devices),
and one gets random clicks and keys.
"""
import argparse
import os
import random
import re
import sys
import tempfile
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bootscope_vm import BootScopeVM, click, drag, open_app  # noqa: E402

failures = []
passed = []
TITLE = 38  # height of a window's title bar


def check(name, ok, detail=""):
    print(f"  [{'PASS' if ok else 'FAIL'}] {name}", flush=True)
    (passed if ok else failures).append(name)
    if not ok and detail:
        print("        " + detail.replace("\n", "\n        ")[:800], flush=True)


def new_disk():
    disk = os.path.join(tempfile.mkdtemp(), "disk.img")
    with open(disk, "wb") as f:
        f.truncate(8 * 1024 * 1024)
    return disk


def shell_tests(shots):
    disk = new_disk()
    vm = BootScopeVM(disk=disk)
    vm.wait_ready()
    text = vm.text()
    check("boots to the shell", "BOOTSCOPE READY" in text)
    check("data disk detected and formatted", "Empty disk formatted with BSFS" in text, text[-1500:])
    check("PS/2 mouse found", "mouse ready on IRQ 12" in text)
    check("virtio pointer found", "Pointer ready (virtio-tablet" in text)

    good = re.search(r"Kernel image measured: (0x[0-9a-f]+)", text).group(1)
    out = vm.run("integrity")
    check("integrity: unchanged kernel gives the same hash", "Result: MATCH" in out and good in out, out)
    out = vm.run("integrity simulate")
    check("integrity: one flipped bit is noticed", "Result: MISMATCH" in out, out)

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
    check("kernel-memory read killed by the MMU", "evil] killed by the CPU: page fault: protection violation" in text)
    check("privileged instruction killed", "priv] killed by the CPU: general protection fault" in text)
    vm.run("mkdir labs")
    vm.run("write labs/notes.txt saved to disk")
    out = vm.run("tree")
    check("directories", "labs/" in out and "notes.txt" in out, out)
    if shots:
        vm.screenshot(os.path.join(shots, "text-mode.png"))
    start = len(vm.text())
    vm.type("desktop\n")
    vm.wait_for("DESKTOP STARTED", 30, start)
    check("back to the desktop from text mode", True)
    vm.close()

    vm = BootScopeVM(disk=disk)
    vm.wait_ready()
    check("file system loaded from disk", "File system loaded from disk" in vm.text())
    out = vm.run("cat labs/notes.txt")
    check("files survive a reboot", "saved to disk" in out, out)
    start = len(vm.text())
    vm.type("crash stack\n")
    vm.wait_for("DOUBLE FAULT", 20, start)
    check("stack overflow shows the panic screen", True)
    if shots:
        vm.screenshot(os.path.join(shots, "panic.png"))
    vm.close()


def desktop_tests(shots):
    folder = shots or tempfile.mkdtemp()
    vm = BootScopeVM(disk=new_disk())
    vm.wait_for("DESKTOP STARTED", 120)
    check("desktop uses the virtio graphics card", "DESKTOP STARTED 1280x720 virtio-gpu" in vm.text())
    time.sleep(1)
    vm.screenshot(os.path.join(folder, "desktop.png"))

    vm.send_serial("@bench\n")
    vm.wait_for("BENCH full screen", 60)
    ms = int(re.search(r"BENCH drag window.*?(\d+) us per frame", vm.text()).group(1)) / 1000
    # Generous limit: CI machines are slow. The old desktop needed 144 ms.
    check(f"dragging a window is smooth ({ms:.1f} ms per frame)", ms < 40)

    # Apps open from the dock and keep working together.
    x, y, w, h = open_app(vm, "Editor")
    vm.type("Hello from the editor")
    vm.key("ctrl-s")
    time.sleep(0.5)
    out = vm.run_via_serial("cat /untitled.txt")
    check("editor saves a file the shell can read", "Hello from the editor" in out, out)

    x, y, w, h = open_app(vm, "Calculator")
    vm.type("12.5*8")
    vm.key("ret")
    time.sleep(0.3)
    vm.screenshot(os.path.join(folder, "calculator.png"))

    x, y, w, h = open_app(vm, "Activity")
    for name in ("counter", "primes"):
        vm.run_via_serial(f"thread start {name}")
    vm.run_via_serial("run evil")
    time.sleep(2)
    vm.screenshot(os.path.join(folder, "activity.png"))
    x, y, w, h = open_app(vm, "Paint")
    drag(vm, (x + 120, y + 200), (x + 400, y + 300))
    # Move the window by its title bar, then to the left edge (it snaps).
    drag(vm, (x + 200, y + 15), (x + 260, y + 60))
    drag(vm, (x + 260, y + 60), (0, 300))
    vm.screenshot(os.path.join(folder, "paint.png"))
    for name in ("Learn", "Terminal", "Files", "Monitor", "Snake", "Settings"):
        open_app(vm, name)
    time.sleep(0.5)
    vm.run_via_serial("version")
    check("all ten apps open at the same time", "PANIC" not in vm.text())
    for _ in range(10):
        vm.key("ctrl-w")
        time.sleep(0.25)
    vm.key("f12")
    vm.wait_for("DESKTOP CLOSED", 15)
    check("F12 leaves the desktop", True)
    vm.close()


def monkey_test(shots, seed=1, events=1500):
    """Random clicks, drags, keys and scrolling must never crash the kernel."""
    rng = random.Random(seed)
    vm = BootScopeVM(disk=new_disk())
    vm.wait_for("DESKTOP STARTED", 120)
    apps = ["Learn", "Activity", "Terminal", "Files", "Editor", "Paint", "Monitor", "Calculator", "Snake", "Settings"]
    keys = ["a", "7", "ret", "spc", "backspace", "delete", "up", "down", "left", "right", "home", "end", "pgup",
            "pgdn", "tab", "esc", "ctrl-s", "ctrl-z", "ctrl-tab", "ctrl-w", "ctrl-l"]
    x = y = 400
    for n in range(events):
        roll = rng.random()
        if roll < 0.08:
            vm.send_serial(f"@open {rng.choice(apps)}\n")
        elif roll < 0.16:
            vm.send_serial(f"@wheel {rng.randint(-5, 5)}\n")
        elif roll < 0.30:
            vm.monitor_cmd(f"sendkey {rng.choice(keys)} 5")
        else:
            # Stay below the top bar's menu: "Power off" is not a crash.
            nx, ny = rng.randint(0, 1279), rng.randint(0, 719)
            if ny < 34 and nx < 130:
                continue
            # Button up, move, button down, and drag to the next place.
            vm.send_serial(f"@mouse {nx} {ny} 0\n@mouse {nx} {ny} 1\n")
            if rng.random() < 0.5:
                x, y = rng.randint(0, 1279), rng.randint(34, 719)
                for i in range(1, 5):
                    vm.send_serial(f"@mouse {nx + (x - nx) * i // 4} {ny + (y - ny) * i // 4} 1\n")
        time.sleep(0.01)
        if n % 100 == 0 and "PANIC" in vm.text():
            break
    vm.send_serial("@mouse 640 360 0\n")
    time.sleep(1)
    text = vm.text()
    crash = text[text.index("PANIC") - 20:][:400] if "PANIC" in text else ""
    alive = not crash and "BootScope v1" in vm.run_via_serial("version", timeout=30)
    check(f"survives {events} random events (seed {seed})", alive, crash)
    vm.close()


def old_hardware_tests(shots):
    vm = BootScopeVM(virtio=False)
    vm.wait_for("DESKTOP STARTED", 120)
    check("desktop works without virtio devices", "VESA framebuffer" in vm.text().split("DESKTOP STARTED")[1])
    vm.monitor_cmd("mouse_move 40 30")
    time.sleep(1)
    path = vm.screenshot(os.path.join(shots or tempfile.mkdtemp(), "fallback.png"))
    check("it draws a frame", os.path.getsize(path) > 50000)
    check("no panic", "PANIC" not in vm.text())
    vm.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--screenshots", help="save screenshots of each demo here")
    args = parser.parse_args()
    if args.screenshots:
        os.makedirs(args.screenshots, exist_ok=True)

    def guarded(test):
        try:
            test(args.screenshots)
        except Exception as e:  # noqa: BLE001 - a crash in one group must not hide the others
            check(f"{test.__name__} ran to the end", False, repr(e))

    threads = [threading.Thread(target=guarded, args=(t,)) for t in (shell_tests, desktop_tests, old_hardware_tests, monkey_test)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    print(f"\n{len(failures)} of {len(passed) + len(failures)} checks failed" if failures
          else f"\nALL {len(passed)} FEATURE TESTS PASSED")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
