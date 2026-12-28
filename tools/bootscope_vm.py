"""Drive a BootScope VM from Python: boot it headless, type commands, read
the serial output and take screenshots. Used by the tests, the web dashboard
and the AI copilot.

    vm = BootScopeVM(image)            # boots QEMU without a window
    vm.wait_ready()
    print(vm.run("vm demo"))           # type a command, return its output
    vm.screenshot("shot.png")
    vm.close()
"""
import os
import re
import socket
import subprocess
import tempfile
import threading
import time

READY = "BOOTSCOPE READY"
# BOOTSCOPE_TCP=1 tries the Windows way on other systems.
USE_SOCKET_FILES = hasattr(socket, "AF_UNIX") and not os.environ.get("BOOTSCOPE_TCP")
DISK_SIZE = 64 * 1024 * 1024  # as in src/main.rs
PROMPT_RE = re.compile(r"BootScope:[^\n>]*> ")

# QEMU `sendkey` names for characters that are not plain letters/digits.
KEYS = {
    " ": "spc", "\n": "ret", "-": "minus", "=": "equal", "[": "bracket_left",
    "]": "bracket_right", ";": "semicolon", "'": "apostrophe", "`": "grave_accent",
    "\\": "backslash", ",": "comma", ".": "dot", "/": "slash",
}
SHIFTED = {
    "!": "1", "@": "2", "#": "3", "$": "4", "%": "5", "^": "6", "&": "7", "*": "8",
    "(": "9", ")": "0", "_": "minus", "+": "equal", "{": "bracket_left",
    "}": "bracket_right", ":": "semicolon", '"': "apostrophe", "~": "grave_accent",
    "|": "backslash", "<": "comma", ">": "dot", "?": "slash",
}


def default_disk():
    """The data disk `cargo run` uses, so files are shared with it."""
    path = os.path.join(os.path.dirname(__file__), "..", "target", "bootscope-disk.img")
    if not os.path.exists(path) or os.path.getsize(path) < DISK_SIZE:
        with open(path, "ab") as f:  # "ab" keeps what is there
            f.truncate(DISK_SIZE)
    return os.path.abspath(path)


def find_image():
    """Newest BIOS image built by `cargo build`."""
    root = os.path.join(os.path.dirname(__file__), "..", "target")
    found = []
    for dirpath, _, files in os.walk(root):
        if "bootscope-bios.img" in files:
            path = os.path.join(dirpath, "bootscope-bios.img")
            found.append((os.path.getmtime(path), path))
    if not found:
        raise FileNotFoundError("run `cargo build` first: no bootscope-bios.img in target/")
    return max(found)[1]


class BootScopeVM:
    def __init__(self, image=None, extra_args=(), disk=None, window=False, virtio=True, network=True):
        self.image = image or find_image()
        self.dir = tempfile.mkdtemp(prefix="bootscope-")
        self.monitor_address = self._new_address("monitor")
        self.serial_address = self._new_address("serial")
        args = [
            "qemu-system-x86_64",
            # snapshot=on: the boot image is never written, so several VMs
            # (tests, dashboard, copilot) can share it.
            "-drive", f"format=raw,file={self.image},if=ide,index=0,snapshot=on",
            "-m", "512M",
            "-rtc", "base=localtime",
            "-monitor", f"{self._qemu_address(self.monitor_address)},server,nowait",
            "-serial", f"{self._qemu_address(self.serial_address)},server,nowait",
            "-no-reboot",
        ]
        if virtio:
            args += ["-vga", "none", "-device", "virtio-vga,xres=1280,yres=720", "-device", "virtio-tablet-pci"]
        if network:
            # The same devices as src/main.rs: a network card behind QEMU's own
            # little router, and random numbers from the host.
            args += ["-netdev", "user,id=net0", "-device", "virtio-net-pci,netdev=net0,disable-legacy=on,romfile=",
                     "-device", "virtio-rng-pci,disable-legacy=on"]
        else:
            args += ["-nic", "none"]
        if not window:
            args += ["-display", "none"]
        if disk:
            args += ["-drive", f"format=raw,file={disk},if=ide,index=1"]
        self.log_path = os.path.join(self.dir, "qemu.log")
        self.qemu = subprocess.Popen(list(args) + list(extra_args),
                                     stdout=subprocess.DEVNULL, stderr=open(self.log_path, "w"))
        self.monitor = self._connect(self.monitor_address)
        self.serial = self._connect(self.serial_address)
        self.output = ""  # everything received on the serial port
        self.lock = threading.Lock()
        self.listeners = []
        threading.Thread(target=self._read_serial, daemon=True).start()

    def _new_address(self, name):
        """Where to reach QEMU: a socket file, or a local port on Windows,
        where Python has no socket files."""
        if USE_SOCKET_FILES:
            return os.path.join(self.dir, name + ".sock")
        with socket.create_server(("127.0.0.1", 0)) as free:  # the system picks a free port
            return free.getsockname()

    @staticmethod
    def _qemu_address(address):
        return f"unix:{address}" if USE_SOCKET_FILES else f"tcp:{address[0]}:{address[1]}"

    def _connect(self, address):
        for _ in range(100):
            try:
                sock = socket.socket(socket.AF_UNIX if USE_SOCKET_FILES else socket.AF_INET)
                sock.connect(address)
                return sock
            except OSError:
                if self.qemu.poll() is not None:
                    break
                time.sleep(0.1)
        with open(self.log_path) as log:
            raise RuntimeError(f"QEMU did not start: {log.read().strip() or 'no error output'}")

    def _read_serial(self):
        while True:
            try:
                data = self.serial.recv(4096)
            except OSError:
                return
            if not data:
                return
            text = data.decode("utf-8", errors="replace").replace("\r", "")
            with self.lock:
                self.output += text
            for listener in list(self.listeners):
                listener(text)

    def text(self):
        with self.lock:
            return self.output

    def wait_for(self, needle, timeout=120, start=0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            index = self.text().find(needle, start)
            if index >= 0:
                return index
            if self.qemu.poll() is not None:
                raise RuntimeError("QEMU exited")
            time.sleep(0.05)
        raise TimeoutError(f"did not see {needle!r} within {timeout}s")

    def wait_ready(self, timeout=180, text_mode=True):
        """Wait until BootScope has booted. It starts in the desktop; with
        text_mode=True we press F12 to get the full-screen shell."""
        start = self.wait_for(READY, timeout)
        if text_mode and "mouse ready" in self.text():
            self.wait_for("DESKTOP STARTED", 30, start)
            self.key("f12")
            self.wait_for("DESKTOP CLOSED", 30, start)
            self.wait_for("BootScope:/> ", 30, self.text().index("DESKTOP CLOSED"))

    def monitor_cmd(self, command):
        self.monitor.sendall((command + "\n").encode())
        time.sleep(0.05)

    def key(self, name):
        self.monitor_cmd(f"sendkey {name}")
        time.sleep(0.03)

    def type(self, text):
        for ch in text:
            if ch in SHIFTED:
                self.key(f"shift-{SHIFTED[ch]}")
            elif ch.isupper():
                self.key(f"shift-{ch.lower()}")
            else:
                self.key(KEYS.get(ch, ch))

    def run_via_serial(self, command, timeout=20):
        """Run a shell command through the host link (@run) and return its
        output. Works even while the shell is busy, e.g. waiting in `ask`."""
        start = len(self.text())
        self.send_serial(f"@run {command}\n")
        end = self.wait_for("@run-done", timeout, start)
        out = self.text()[start:end]
        out = re.sub(r"\x08 \x08", "", out)
        lines = [l for l in out.splitlines() if not l.startswith("copilot runs> ")]
        return "\n".join(lines).strip()

    def send_serial(self, text):
        """Send bytes to the kernel's COM1 receiver."""
        self.serial.sendall(text.encode())

    def run(self, command, timeout=30):
        """Type a shell command, press Enter, return its output (without prompt)."""
        start = len(self.text())
        self.type(command + "\n")
        echo = self.wait_for(command, timeout, start)
        deadline = time.time() + timeout
        while True:
            match = PROMPT_RE.search(self.text(), echo + len(command))
            if match:
                break
            if time.time() > deadline:
                raise TimeoutError(f"no prompt after {command!r}")
            time.sleep(0.05)
        out = self.text()[echo + len(command):match.start()]
        return re.sub(r"\x08 \x08", "", out).strip("\n")

    def screenshot(self, path):
        path = os.path.abspath(path)
        if os.path.exists(path):
            os.remove(path)
        self.monitor_cmd(f"screendump {path.replace(os.sep, '/')} -f png")
        for _ in range(100):
            if os.path.exists(path) and os.path.getsize(path) > 0:
                time.sleep(0.2)
                return path
            time.sleep(0.05)
        raise RuntimeError("screendump failed")

    def close(self):
        try:
            self.monitor_cmd("quit")
        except OSError:
            pass
        try:
            self.qemu.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.qemu.kill()


def open_app(vm, name):
    """Open an app (or bring it to the front). Returns its window's
    (x, y, width, height) from when it was first opened."""
    vm.send_serial(f"@open {name}\n")
    time.sleep(0.6)
    places = re.findall(rf"WINDOW {name} (-?\d+) (-?\d+) (\d+) (\d+)", vm.text())
    return tuple(int(n) for n in places[-1])


def click(vm, x, y):
    """Click the desktop at an exact pixel (through the serial host link)."""
    vm.send_serial(f"@mouse {x} {y} 0\n")
    time.sleep(0.15)
    vm.send_serial(f"@mouse {x} {y} 1\n")
    time.sleep(0.15)
    vm.send_serial(f"@mouse {x} {y} 0\n")
    time.sleep(0.3)


def drag(vm, start, end, steps=10):
    (x0, y0), (x1, y1) = start, end
    vm.send_serial(f"@mouse {x0} {y0} 1\n")
    time.sleep(0.1)
    for i in range(1, steps + 1):
        vm.send_serial(f"@mouse {x0 + (x1 - x0) * i // steps} {y0 + (y1 - y0) * i // steps} 1\n")
        time.sleep(0.05)
    vm.send_serial(f"@mouse {x1} {y1} 0\n")
    time.sleep(0.3)
