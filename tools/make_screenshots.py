#!/usr/bin/env python3
"""Regenerate the screenshots used by the README and the website (docs/screenshots/)."""
import http.server
import os
import sys
import tempfile
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bootscope_vm import DISK_SIZE, BootScopeVM, click, drag, open_app  # noqa: E402

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "docs", "screenshots")


class Page(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        body = b"""<title>Operating systems</title><h1>What is an operating system?</h1>
<p>An <b>operating system</b> looks after the <a href=/cpu>processor</a>, the <a href=/ram>memory</a>, the <a href=/disk>disk</a> and all
devices, so that programs do not have to.</p><h2>The main jobs</h2><ul><li>Give every program its turn on the processor</li>
<li>Give every program its own memory, and protect it</li><li>Keep files on the disk</li><li>Speak to devices through drivers</li></ul>
<h2>Compare</h2><table border=1><tr><th>Part</th><th>In BootScope</th></tr><tr><td>Scheduler</td><td>10 ms turns, the desktop goes first</td></tr>
<tr><td>Memory</td><td>4 KB pages, on demand, with swap</td></tr><tr><td>Files</td><td>BSFS, safe against power failures</td></tr></table>
<form action=/find><p>Search: <input name=q value="page fault"> <input type=submit value=Find></p></form>"""
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main():
    os.makedirs(OUT, exist_ok=True)
    disk = os.path.join(tempfile.mkdtemp(), "disk.img")
    with open(disk, "wb") as f:
        f.truncate(DISK_SIZE)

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
    for i in range(5, 9):
        vm.run_via_serial(f"thread kill {i}")
    vm.key("ctrl-w")
    time.sleep(0.4)

    # Memory, with a program that needs swap
    x, y, w, h = open_app(vm, "Memory")
    click(vm, x + 150, y + 38 + 28)
    vm.run_via_serial("run grow")
    vm.run_via_serial("run hungry")
    time.sleep(3)
    shot("memory.png")
    vm.key("ctrl-w")
    time.sleep(0.4)

    # Paint
    x, y, w, h = open_app(vm, "Paint")
    top = y + 38

    def tool(i):
        click(vm, x + 24 + (i % 2) * 37, top + 65 + (i // 2) * 37)

    for i, (a, b) in ((8, ((60, 60), (240, 200))), (9, ((280, 60), (440, 210))), (10, ((480, 60), (640, 210))), (7, ((80, 260), (300, 340)))):
        tool(i)
        drag(vm, (x + 100 + a[0], top + a[1]), (x + 100 + b[0], top + b[1]))
    tool(5)
    click(vm, x + 440, top + 280)
    vm.type("Made in BootScope\n")
    shot("paint.png")
    vm.key("ctrl-w")
    time.sleep(0.5)
    vm.key("ret")
    time.sleep(0.4)

    # Internet: a page from a small web server in this script
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    open_app(vm, "Internet")
    vm.key("ctrl-l")
    vm.type(f"10.0.2.2:{server.server_address[1]}\n")
    time.sleep(3)
    shot("internet.png")
    vm.key("ctrl-w")
    time.sleep(0.4)

    # Light mode
    x, y, w, h = open_app(vm, "Settings")
    click(vm, x + 194 + 90 + 108 + 50, y + 38 + 75)
    click(vm, x + 194 + 160 + 80, y + 38 + 184 + 40)
    drag(vm, (x + 300, y + 18), (420, 90))
    x, y, w, h = open_app(vm, "Calculator")
    vm.type("12.5*8")
    vm.key("ret")
    drag(vm, (x + 140, y + 18), (1010, 62))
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
