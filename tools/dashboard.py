#!/usr/bin/env python3
"""BootScope Lab Dashboard: run and control BootScope from your web browser.

Boots BootScope in QEMU (no window) and serves a page at http://localhost:8080
with the live screen (click it to type, click the desktop to use the mouse),
the serial log, one-click demo commands, and the AI copilot chat.

    cargo build
    python3 tools/dashboard.py            # then open http://localhost:8080
    python3 tools/dashboard.py --mock     # copilot without API calls
    python3 tools/dashboard.py --port 9000

Only listens on 127.0.0.1: the page can control the VM, so it is not exposed
to your network.
"""
import argparse
import json
import os
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bootscope_vm import BootScopeVM, default_disk  # noqa: E402

PAGE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "web", "dashboard.html")
# Browser key names -> QEMU sendkey names.
SPECIAL_KEYS = {
    "Enter": "ret", "Backspace": "backspace", "Escape": "esc", "F12": "f12", "ArrowUp": "up",
    "ArrowDown": "down", "ArrowLeft": "left", "ArrowRight": "right", "Tab": "tab",
}


class Lab:
    def __init__(self, mock, use_disk):
        self.mock = mock
        self.use_disk = use_disk
        self.lock = threading.Lock()
        self.shot_path = os.path.join(tempfile.mkdtemp(prefix="bootscope-dash-"), "screen.png")
        self.shot = b""
        self.shot_time = 0.0
        self.boot()

    def boot(self):
        self.vm = BootScopeVM(disk=default_disk() if self.use_disk else None)
        self.copilot = None

    def get_copilot(self):
        if self.copilot is None:
            from copilot import Copilot
            self.copilot = Copilot(self.vm, mock=self.mock, log=lambda *a: None)
        return self.copilot

    def screen(self):
        # One screenshot per 250 ms is plenty, however many requests arrive.
        with self.lock:
            if time.time() - self.shot_time > 0.25:
                try:
                    self.vm.screenshot(self.shot_path)
                    with open(self.shot_path, "rb") as f:
                        self.shot = f.read()
                except (RuntimeError, OSError):
                    pass
                self.shot_time = time.time()
            return self.shot

    def restart(self):
        with self.lock:
            self.vm.close()
            self.boot()


class Handler(BaseHTTPRequestHandler):
    lab: Lab = None

    def log_message(self, *args):
        pass

    def send(self, code, body, ctype="application/json"):
        if isinstance(body, (dict, list)):
            body = json.dumps(body).encode()
        elif isinstance(body, str):
            body = body.encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        lab = self.lab
        if self.path in ("/", "/index.html"):
            with open(PAGE, "rb") as f:
                return self.send(200, f.read(), "text/html; charset=utf-8")
        if self.path.startswith("/screen.png"):
            return self.send(200, lab.screen(), "image/png")
        if self.path.startswith("/serial"):
            start = int(self.path.split("from=")[-1]) if "from=" in self.path else 0
            text = lab.vm.text()
            return self.send(200, {"text": text[start:], "next": len(text),
                                   "running": lab.vm.qemu.poll() is None})
        return self.send(404, {"error": "not found"})

    def do_POST(self):
        lab = self.lab
        # Basic CSRF guard: only accept requests from our own page.
        origin = self.headers.get("Origin", "")
        if origin and not origin.startswith(("http://127.0.0.1", "http://localhost")):
            return self.send(403, {"error": "forbidden"})
        length = int(self.headers.get("Content-Length", 0))
        data = json.loads(self.rfile.read(length) or b"{}")
        try:
            if self.path == "/type":
                lab.vm.type(str(data.get("text", ""))[:500])
            elif self.path == "/key":
                key = SPECIAL_KEYS.get(data.get("key"))
                if key:
                    lab.vm.key(key)
            elif self.path == "/command":
                # On the desktop, commands belong in the Terminal window.
                lab.vm.send_serial("@open Terminal\n")
                time.sleep(0.3)
                lab.vm.type(str(data.get("command", ""))[:200] + "\n")
            elif self.path == "/mouse":
                x, y, b = int(data["x"]), int(data["y"]), int(data.get("buttons", 0))
                lab.vm.send_serial(f"@mouse {x} {y} {b}\n")
            elif self.path == "/ask":
                question = str(data.get("question", ""))[:2000]
                return self.send(200, {"answer": lab.get_copilot().ask(question)})
            elif self.path == "/restart":
                lab.restart()
            else:
                return self.send(404, {"error": "not found"})
        except Exception as e:  # report instead of dropping the connection
            return self.send(500, {"error": str(e)})
        return self.send(200, {"ok": True})


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--port", type=int, default=8080)
    parser.add_argument("--mock", action="store_true", help="copilot without API calls")
    parser.add_argument("--no-disk", action="store_true")
    args = parser.parse_args()
    print("Booting BootScope...")
    Handler.lab = Lab(args.mock, not args.no_disk)
    Handler.lab.vm.wait_ready(text_mode=False)
    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    print(f"BootScope Lab Dashboard: http://localhost:{args.port}  (Ctrl+C to stop)")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        Handler.lab.vm.close()


if __name__ == "__main__":
    main()
