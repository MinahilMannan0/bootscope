#!/usr/bin/env python3
"""BootScope Copilot: an AI assistant that lives next to the running OS.

It boots BootScope in QEMU (with a window) and listens on the serial port.
When you type `ask <question>` inside BootScope, the question reaches this
program, which asks Claude. Claude can look around before answering: it can
run BootScope shell commands (you will see them run on screen) and read the
kernel's source code. The answer is sent back and printed inside BootScope.

You can also type questions straight into this terminal.

Setup (once):
    pip install anthropic
    ant auth login        # or: export ANTHROPIC_API_KEY=...
    cargo build

Run:
    python3 tools/copilot.py            # boots BootScope with a window
    python3 tools/copilot.py --headless # no window (questions from this terminal)
    python3 tools/copilot.py --mock     # no API calls: canned answers, to try the plumbing
"""
import argparse
import os
import re
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bootscope_vm import BootScopeVM, default_disk  # noqa: E402

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
SOURCE_DIR = os.path.join(REPO, "kernel", "src")
MODEL = "claude-opus-5-5"

SYSTEM = """You are the BootScope Copilot, a friendly teaching assistant built into \
BootScope, a small x86_64 operating system written in Rust for a university \
Operating Systems course. Students ask you how the OS works and what is \
happening in it right now.

You can inspect the live system with run_command (BootScope shell commands; \
'help' lists them - useful ones: info, mem, vm, threads, irq, ls, tree, progs, \
uptime) and read the kernel source with list_source_files and read_source_file. \
Look before you answer when the question is about the current state or about \
how something is implemented, and cite the file and function you mean.

Your answer is printed on an 80-column text screen without Markdown rendering: \
write plain text in short paragraphs, no headings, no tables, no bold, and keep \
it under about 15 lines unless the student asks for detail. Explain OS concepts \
in simple words and connect them to what BootScope actually does."""

TOOLS = [
    {
        "name": "run_command",
        "description": "Run one BootScope shell command in the live OS and return its text "
                       "output. The student sees it run on screen. Not allowed: reboot, "
                       "shutdown, crash, desktop, textmode, ask.",
        "input_schema": {
            "type": "object",
            "properties": {"command": {"type": "string", "description": "e.g. 'threads' or 'vm demo'"}},
            "required": ["command"],
            "additionalProperties": False,
        },
        "strict": True,
    },
    {
        "name": "list_source_files",
        "description": "List the kernel's Rust source files with their sizes and first doc line.",
        "input_schema": {"type": "object", "properties": {}, "additionalProperties": False},
        "strict": True,
    },
    {
        "name": "read_source_file",
        "description": "Read one kernel source file from kernel/src, e.g. 'thread.rs'.",
        "input_schema": {
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"],
            "additionalProperties": False,
        },
        "strict": True,
    },
]


def list_sources():
    rows = []
    for name in sorted(os.listdir(SOURCE_DIR)):
        if name.endswith(".rs"):
            path = os.path.join(SOURCE_DIR, name)
            with open(path, encoding="utf-8") as f:
                first = next((l.strip("/! \n") for l in f if l.startswith("//!")), "")
            rows.append(f"{name} ({os.path.getsize(path)} bytes): {first}")
    return "\n".join(rows)


def read_source(name):
    name = os.path.basename(name)  # no paths outside kernel/src
    path = os.path.join(SOURCE_DIR, name)
    if not name.endswith(".rs") or not os.path.exists(path):
        return f"No such file: {name}. Use list_source_files."
    with open(path, encoding="utf-8") as f:
        return f.read()


class Copilot:
    def __init__(self, vm, mock=False, log=print):
        self.vm = vm
        self.mock = mock
        self.log = log
        self.lock = threading.Lock()  # one question at a time
        if not mock:
            import anthropic
            self.client = anthropic.Anthropic()

    def tool(self, name, args):
        if name == "run_command":
            self.log(f"  [tool] run_command: {args['command']}")
            return self.vm.run_via_serial(args["command"])[:6000] or "(no output)"
        if name == "list_source_files":
            self.log("  [tool] list_source_files")
            return list_sources()
        if name == "read_source_file":
            self.log(f"  [tool] read_source_file: {args['name']}")
            return read_source(args["name"])
        return f"Unknown tool {name}"

    def ask(self, question):
        with self.lock:
            if self.mock:
                return self._mock_answer(question)
            return self._claude_answer(question)

    def _claude_answer(self, question):
        import anthropic
        messages = [{"role": "user", "content": question}]
        for _ in range(12):  # tool rounds
            try:
                response = self.client.beta.messages.create(
                    model=MODEL,
                    max_tokens=16000,
                    system=SYSTEM,
                    tools=TOOLS,
                    messages=messages,
                    thinking={"type": "adaptive"},
                    output_config={"effort": "medium"},
                    betas=["server-side-fallback-2026-07-01"],
                    fallbacks="default",
                )
            except anthropic.AuthenticationError:
                return ("The copilot has no valid Claude credentials. On the host run "
                        "'ant auth login' or set ANTHROPIC_API_KEY, then restart tools/copilot.py.")
            except anthropic.RateLimitError:
                return "The Claude API is busy (rate limited). Please ask again in a minute."
            except anthropic.APIStatusError as e:
                return f"The Claude API returned an error ({e.status_code})."
            except anthropic.APIConnectionError:
                return "The copilot could not reach the Claude API. Check the host's internet connection."

            if response.stop_reason == "refusal":
                return "Sorry, I can't help with that one."
            messages.append({"role": "assistant", "content": response.content})
            if response.stop_reason == "pause_turn":
                continue
            calls = [b for b in response.content if b.type == "tool_use"]
            if response.stop_reason != "tool_use" or not calls:
                text = "\n".join(b.text for b in response.content if b.type == "text").strip()
                return text or "(no answer)"
            results = []
            for call in calls:
                try:
                    out = self.tool(call.name, call.input)
                    results.append({"type": "tool_result", "tool_use_id": call.id, "content": out})
                except Exception as e:  # e.g. the OS did not answer in time
                    results.append({"type": "tool_result", "tool_use_id": call.id,
                                    "content": f"Tool failed: {e}", "is_error": True})
            messages.append({"role": "user", "content": results})
        return "I ran out of steps while investigating. Try a narrower question."

    def _mock_answer(self, question):
        """Offline answers, so the whole path can be tried without an API key."""
        q = question.lower()
        if "thread" in q or "task" in q or "schedul" in q:
            out = self.tool("run_command", {"command": "threads"})
            return ("(mock copilot - no API call) BootScope switches threads preemptively: "
                    "the timer interrupt fires every 10 ms and thread.rs saves all registers "
                    "of the running thread on its stack, then picks the next ready one.\n"
                    "Right now:\n" + out)
        if "memory" in q or "page" in q or "vm" in q:
            out = self.tool("run_command", {"command": "vm"})
            return ("(mock copilot - no API call) Virtual addresses are translated by "
                    "4-level page tables; memory.rs owns the frame allocator.\n" + out)
        return ("(mock copilot - no API call) I am running in mock mode. Start "
                "tools/copilot.py without --mock, with Claude credentials, for real answers.")


def to_screen(text, width=76):
    """Make text safe for BootScope's screen: ASCII only, wrapped lines."""
    table = {"‘": "'", "’": "'", "“": '"', "”": '"', "–": "-",
             "—": "-", "…": "...", "→": "->", "•": "*", " ": " "}
    text = "".join(table.get(c, c) for c in text)
    text = re.sub(r"\*\*(.+?)\*\*", r"\1", text)   # stray Markdown bold
    text = text.encode("ascii", "replace").decode().replace("?", "?")
    lines = []
    for para in text.splitlines():
        while len(para) > width:
            cut = para.rfind(" ", 0, width)
            cut = cut if cut > 20 else width
            lines.append(para[:cut])
            para = para[cut:].lstrip()
        lines.append(para)
    return lines


def answer_in_os(vm, answer):
    for line in to_screen(answer):
        vm.send_serial(f"@answer {line}\n")
        time.sleep(0.01)
    vm.send_serial("@answer-end\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--headless", action="store_true", help="no QEMU window")
    parser.add_argument("--mock", action="store_true", help="canned answers, no API calls")
    parser.add_argument("--no-disk", action="store_true", help="no data disk")
    args = parser.parse_args()

    print("Booting BootScope...")
    vm = BootScopeVM(window=not args.headless, disk=None if args.no_disk else default_disk())
    vm.wait_ready(text_mode=False)
    copilot = Copilot(vm, mock=args.mock)
    print("BootScope is ready. Type 'ask <question>' inside BootScope, or a question here (Ctrl+C quits).")

    def serve_os_questions():
        seen = 0
        while vm.qemu.poll() is None:
            text = vm.text()
            for match in re.finditer(r"@ask (.*)\n", text[seen:]):
                question = match.group(1).strip()
                print(f"\n[BootScope asks] {question}")
                answer = copilot.ask(question)
                print(f"[Copilot] {answer}\n")
                answer_in_os(vm, answer)
            seen = max(seen, text.rfind("\n") + 1)
            time.sleep(0.2)
        print("QEMU has exited.")
        os._exit(0)

    threading.Thread(target=serve_os_questions, daemon=True).start()
    try:
        while True:
            question = input("you> ").strip()
            if question:
                print(copilot.ask(question))
    except (KeyboardInterrupt, EOFError):
        pass
    finally:
        vm.close()


if __name__ == "__main__":
    main()
