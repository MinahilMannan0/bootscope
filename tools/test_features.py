#!/usr/bin/env python3
"""Automated feature tests: boot BootScope headless, use every major feature,
and check the results. Runs in CI after `cargo build`.

    python3 tools/test_features.py [--screenshots DIR]

Several virtual machines run at the same time: one tests the kernel through the
text shell, one memory and the disk format, one the internet (against a small web
server in this script), one the desktop, one old hardware (no virtio devices), and
one gets random clicks and keys. The internet tests make a certificate with openssl.
"""
import argparse
import http.server
import os
import random
import re
import ssl
import struct
import subprocess
import sys
import tempfile
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bootscope_vm import DISK_SIZE, BootScopeVM, click, drag, open_app  # noqa: E402

failures = []
passed = []
TITLE = 38  # height of a window's title bar


def check(name, ok, detail=""):
    print(f"  [{'PASS' if ok else 'FAIL'}] {name}", flush=True)
    (passed if ok else failures).append(name)
    if not ok and detail:
        print("        " + detail.replace("\n", "\n        ")[:800], flush=True)


def new_disk(size=DISK_SIZE):
    disk = os.path.join(tempfile.mkdtemp(), "disk.img")
    with open(disk, "wb") as f:
        f.truncate(size)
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


def fnv1a(data):
    n = 0xCBF29CE484222325
    for b in data:
        n = (n ^ b) * 0x100000001B3 % 2**64
    return n


def version_1_disk(files):
    """A disk as BootScope 1.0 wrote it."""
    body = b"".join(struct.pack("<BHI", 0, len(p), len(d)) + p.encode() + d for p, d in files.items())
    header = b"BSFS" + bytes([1, 0, 0, 0]) + struct.pack("<IIQ", len(files), len(body), fnv1a(body))
    disk = new_disk()
    with open(disk, "r+b") as f:
        f.write(header.ljust(512, b"\0") + body)
    return disk


def memory_and_disk_tests(shots):
    disk = version_1_disk({"/old.txt": b"written by version 1", "/big.txt": b"x" * 5000})
    vm = BootScopeVM(disk=disk, network=False)
    vm.wait_ready()
    out = vm.run("cat old.txt")
    check("a disk from BootScope 1.0 can still be read", "written by version 1" in out, out)
    check("swap space is ready", "of the disk is swap space" in vm.text())
    for command in ("run greedy", "run overflow", "run hungry"):
        vm.run(command)
    vm.wait_for("Every number was right", 60)
    text = vm.text()
    check("a program that needs swap finds all its data again", True)
    check("a program that asks for too much memory is refused", "The kernel said no" in text)
    check("a full stack stops only that program", "overflow] killed by the CPU: stack overflow" in text, text[-1500:])

    vm.run("write a.txt first")
    vm.run("mkdir box")
    vm.run("cp a.txt box/b.txt")
    vm.run("mv a.txt c.txt")
    out = vm.run("cat box/b.txt") + vm.run("cat c.txt")
    check("copy and rename files", out.count("first") == 2, out)
    vm.run("trash c.txt")
    out = vm.run("ls")
    check("the trash", "c.txt" not in out, out)
    out = vm.run("calc 2^10 + sqrt(16)")
    check("calc works out formulas", "1028" in out, out)
    vm.run("write last.txt the final save")
    vm.close()

    # Damage the newest "start here" block, as if the power failed while it was
    # written. The disk must still hold the complete state before that save.
    with open(disk, "r+b") as f:
        blocks = f.read(1024)
        newest = max((0, 1), key=lambda i: struct.unpack_from("<Q", blocks, 512 * i + 8)[0])
        f.seek(512 * newest)
        f.write(b"\xff" * 512)
    vm = BootScopeVM(disk=disk, network=False)
    vm.wait_ready()
    out = vm.run("ls")
    check("power failure during a save: the state before it is intact", "old.txt" in out and "last.txt" not in out, out)
    vm.close()


class Website(http.server.BaseHTTPRequestHandler):
    asked = []

    def log_message(self, *args):
        pass

    def do_GET(self):
        Website.asked.append(self.path)
        if self.path == "/moved":
            self.send_response(302)
            self.send_header("Location", "/")
            self.send_header("Content-Length", "0")
            return self.end_headers()
        body = {"/ca.der": Website.authority, "/big": bytes(range(256)) * 4096}.get(
            self.path, b"<title>Test page</title><h1>Hello internet</h1><p>A <a href='/second'>link</a>.</p>")
        self.send_response(200)
        self.send_header("Content-Type", "text/html" if self.path in ("/", "/second") else "application/octet-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def start_websites():
    """One normal and one encrypted web server. Returns their ports."""
    folder = tempfile.mkdtemp()

    def openssl(*args):
        subprocess.run(["openssl", *args], check=True, cwd=folder, capture_output=True)

    openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-keyout", "ca.key", "-out", "ca.pem",
            "-days", "2", "-subj", "/CN=Test authority", "-addext", "basicConstraints=critical,CA:TRUE")
    openssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-keyout", "site.key", "-out", "site.csr", "-subj", "/CN=secure.test")
    with open(os.path.join(folder, "names"), "w") as f:
        f.write("subjectAltName=DNS:secure.test")
    openssl("x509", "-req", "-in", "site.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-out", "site.pem", "-days", "2", "-extfile", "names")
    openssl("x509", "-in", "ca.pem", "-outform", "der", "-out", "ca.der")
    with open(os.path.join(folder, "ca.der"), "rb") as f:
        Website.authority = f.read()
    ports = []
    for secure in (False, True):
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Website)
        if secure:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(os.path.join(folder, "site.pem"), os.path.join(folder, "site.key"))
            server.socket = context.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        ports.append(server.server_address[1])
    return ports


def internet_tests(shots):
    plain, secure = start_websites()
    site = f"http://10.0.2.2:{plain}"  # QEMU's name for this computer
    vm = BootScopeVM(disk=new_disk())
    vm.wait_for("DESKTOP STARTED", 120)

    def job(command):
        start = len(vm.text())
        vm.send_serial(f"@run {command}\n")
        end = vm.wait_for("@job-done", 60, start)
        return vm.text()[start:end]

    time.sleep(2)
    out = vm.run_via_serial("ip")
    check("network card gets an address (DHCP)", "10.0.2.15" in out, out)
    out = job("ping 10.0.2.2")
    check("ping gets an answer", " ms" in out, out)
    out = job(f"fetch {site}/moved")
    check("load a web page, also after a redirect", "Hello internet" in out, out)
    out = job(f"download {site}/big /big.bin")
    out += vm.run_via_serial("ls /")
    check("download 1 MB to a file", "big.bin" in out, out)
    vm.run_via_serial("write /hosts.txt 10.0.2.2 secure.test")
    out = job(f"fetch https://secure.test:{secure}/")
    check("HTTPS: an unknown certificate is refused", "NOT SAFE" in out and "Hello internet" not in out, out)
    vm.run_via_serial("mkdir /certificates")
    job(f"download {site}/ca.der /certificates/test.der")
    out = job(f"fetch https://secure.test:{secure}/")
    check("HTTPS: a trusted certificate is accepted", "Hello internet" in out, out)
    out = job(f"fetch https://10.0.2.2:{secure}/")
    check("HTTPS: a certificate for another name is refused", "NOT SAFE" in out, out)

    x, y, w, h = open_app(vm, "Internet")
    vm.key("ctrl-l")
    Website.asked.clear()
    vm.type(f"10.0.2.2:{plain}/second\n")
    time.sleep(3)
    if shots:
        vm.screenshot(os.path.join(shots, "internet.png"))
    check("the browser opens a typed address", "/second" in Website.asked, str(Website.asked))
    check("no panic while online", "PANIC" not in vm.text())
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
    vm.key("ret")  # accept the suggested name
    time.sleep(0.8)
    out = vm.run_via_serial("cat /Documents/untitled.txt")
    check("editor saves a file the shell can read", "Hello from the editor" in out, out)

    x, y, w, h = open_app(vm, "Calculator")
    vm.type("12.5*8")
    vm.key("ret")
    time.sleep(0.3)
    vm.screenshot(os.path.join(folder, "calculator.png"))
    # Copy the result and paste it into the Terminal.
    vm.key("ctrl-a")
    vm.key("ctrl-c")
    open_app(vm, "Terminal")
    vm.type("write /pasted.txt ")
    vm.key("ctrl-v")
    vm.key("ret")
    time.sleep(0.8)
    out = vm.run_via_serial("cat /pasted.txt")
    check("copy in one app and paste in another", "100" in out, out)

    x, y, w, h = open_app(vm, "Activity")
    for name in ("counter", "primes"):
        vm.run_via_serial(f"thread start {name}")
    vm.run_via_serial("run evil")
    time.sleep(2)
    vm.screenshot(os.path.join(folder, "activity.png"))
    x, y, w, h = open_app(vm, "Paint")
    drag(vm, (x + 120, y + 200), (x + 400, y + 300))
    vm.key("ctrl-s")
    time.sleep(0.6)
    vm.key("ret")
    time.sleep(1)
    out = vm.run_via_serial("ls /Pictures")
    check("Paint saves a picture", ".png" in out, out)
    # Move the window by its title bar, then to the left edge (it snaps).
    drag(vm, (x + 200, y + 15), (x + 260, y + 60))
    drag(vm, (x + 260, y + 60), (0, 300))
    vm.screenshot(os.path.join(folder, "paint.png"))
    for name in ("Learn", "Terminal", "Files", "Monitor", "Snake", "Settings", "Internet", "Memory"):
        open_app(vm, name)
    time.sleep(0.5)
    vm.run_via_serial("version")
    check("all twelve apps open at the same time", "PANIC" not in vm.text())
    for _ in range(12):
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
    apps = ["Learn", "Activity", "Terminal", "Files", "Editor", "Paint", "Monitor", "Calculator", "Snake", "Settings", "Internet", "Memory"]
    keys = ["a", "7", "ret", "spc", "backspace", "delete", "up", "down", "left", "right", "home", "end", "pgup",
            "pgdn", "tab", "esc", "ctrl-s", "ctrl-z", "ctrl-tab", "ctrl-w", "ctrl-l", "ctrl-a", "ctrl-c", "ctrl-x", "ctrl-v", "ctrl-y", "ctrl-f", "f2"]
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
            vm.send_serial(f"@mouse {nx} {ny} 0\n@mouse {nx} {ny} {2 if rng.random() < 0.15 else 1}\n")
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
    alive = not crash and "BootScope v2" in vm.run_via_serial("version", timeout=30)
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
    parser.add_argument("--only", help="run only the test groups with this word in their name")
    args = parser.parse_args()
    if args.screenshots:
        os.makedirs(args.screenshots, exist_ok=True)

    def guarded(test):
        try:
            test(args.screenshots)
        except Exception as e:  # noqa: BLE001 - a crash in one group must not hide the others
            check(f"{test.__name__} ran to the end", False, repr(e))

    tests = (shell_tests, memory_and_disk_tests, internet_tests, desktop_tests, old_hardware_tests, monkey_test)
    threads = [threading.Thread(target=guarded, args=(t,)) for t in tests]
    # `--only internet` runs just the groups with that word in their name.
    if args.only:
        threads = [t for t, test in zip(threads, tests) if args.only in test.__name__]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    print(f"\n{len(failures)} of {len(passed) + len(failures)} checks failed" if failures
          else f"\nALL {len(passed)} FEATURE TESTS PASSED")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
