#!/usr/bin/env python3
"""Check switching from an attached browser to the agent lane.

The attached browser must stay untouched whether the controlled tab is
open or externally closed. Invalid commands must not expose the previous
profile while a switch is pending.

Fully isolated: scratch HOME + scratch headless Chromium on an ephemeral
debug port + scratch BLADE_HOME; no display leak; cleans up its own
processes. Exit 0 = the contract holds.

Run:  python3 tools/rb_live/attach_drift.py
      BLADEBRO=/path/to/bladebro python3 tools/rb_live/attach_drift.py
"""
import http.server
import json
import os
import signal
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

ROOT = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(ROOT, "..", ".."))
BIN = os.environ.get("BLADEBRO", os.path.join(REPO, "target", "release", "bladebro"))
CHROME = os.environ.get("CHROME_PATH", "/usr/sbin/chromium")

failures = 0


def check(name, ok, detail=""):
    global failures
    print(("PASS  " if ok else "FAIL  ") + name + ("" if ok else f"  {detail}"))
    if not ok:
        failures += 1


def write_cfg(enabled):
    os.makedirs(BLADE_HOME, exist_ok=True)
    cfg = {
        "enabled": enabled, "mode": "attach", "browser": "chromium",
        "profile": "Default", "binary": None, "visible": False,
        "idle_shutdown": False, "idle_hum": True,
    }
    with open(os.path.join(BLADE_HOME, "realbrowser.json"), "w") as f:
        f.write(json.dumps(cfg, indent=2))


def clean_env():
    env = dict(os.environ)
    env["HOME"] = USERHOME
    env["XDG_CONFIG_HOME"] = os.path.join(USERHOME, ".config")
    env["CHROME_PATH"] = CHROME
    for k in ("WAYLAND_DISPLAY", "DISPLAY", "XAUTHORITY", "BLADE_LANE"):
        env.pop(k, None)
    return env


class Mcp:
    def __init__(self):
        env = clean_env()
        env["BLADE_HOME"] = BLADE_HOME
        self.p = subprocess.Popen(
            [BIN, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, text=True, env=env,
        )
        stdin, stdout = self.p.stdin, self.p.stdout
        assert stdin is not None and stdout is not None
        self.stdin = stdin
        self.stdout = stdout
        self.seq = 100
        self.call("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                 "clientInfo": {"name": "rb-live", "version": "1"}})
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def send(self, o):
        self.stdin.write(json.dumps(o) + "\n")
        self.stdin.flush()

    def call(self, method, params=None):
        self.seq += 1
        mid = self.seq
        m = {"jsonrpc": "2.0", "id": mid, "method": method}
        if params:
            m["params"] = params
        self.send(m)
        end = time.time() + 240
        while time.time() < end:
            line = self.stdout.readline()
            if not line:
                break
            try:
                o = json.loads(line)
            except Exception:
                continue
            if o.get("id") == mid:
                return o
        return None

    def tool(self, name, args):
        r = self.call("tools/call", {"name": name, "arguments": args})
        if r is None:
            return "timeout"
        try:
            return " || ".join(b.get("text", "") for b in r["result"]["content"])
        except Exception:
            return json.dumps(r)[:400]

    def close(self):
        try:
            self.stdin.close()
        except Exception:
            pass
        try:
            self.p.wait(timeout=15)
        except Exception:
            self.p.kill()


def pids_under(path):
    """Match the exact scratch profile root for both Chrome and Chromium."""
    root = os.fsencode(os.path.abspath(path)) + b"/"
    out = []
    for pid in os.listdir("/proc"):
        if not pid.isdigit():
            continue
        try:
            with open(f"/proc/{pid}/cmdline", "rb") as f:
                # Chrome can rewrite argv into a single process title.
                args = b" " + f.read().replace(b"\0", b" ")
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
        if b" --type=" in args or b"chrome_crashpad" in args:
            continue
        if b" --user-data-dir=" + root in args:
            out.append(int(pid))
    return out


def kill_under(path):
    for pid in pids_under(path):
        try:
            os.kill(pid, signal.SIGTERM)
        except Exception:
            pass


def debug_url(path):
    port_file = os.path.join(USERHOME, ".config", "chromium", "DevToolsActivePort")
    with open(port_file) as f:
        port = int(f.readline())
    return f"http://127.0.0.1:{port}/json/{path}"


def scratch_pages():
    with urllib.request.urlopen(debug_url("list"), timeout=5) as response:
        return {t["id"]: t.get("url") or "" for t in json.load(response) if t.get("type") == "page"}


def main():
    if not os.path.exists(BIN):
        print(f"binary not found: {BIN}")
        return 2
    if not os.path.exists(CHROME):
        print(f"chromium not found: {CHROME}")
        return 2
    os.makedirs(os.path.join(USERHOME, ".config", "chromium", "Default"), exist_ok=True)
    with open(os.path.join(USERHOME, ".config", "chromium", "Default", "Preferences"), "w") as f:
        f.write("{}")
    with open(os.path.join(USERHOME, ".config", "chromium", "Local State"), "w") as f:
        f.write('{"profile":{"info_cache":{"Default":{"name":"Main"}}}}')

    # Attachment ownership must not depend on DNS, TLS or an external site's
    # availability. A Chrome network-error document can retain the attempted
    # target URL; require the local document marker as well as navigation text.
    class Fixture(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            marker = self.path.lstrip("/")
            if marker not in ("attached", "detached", "closing"):
                self.send_error(404)
                return
            body = (f'<!doctype html><title>Attach drift {marker}</title>'
                    f'<body data-marker="{marker}"><main>{marker}</main>').encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    origin = f"http://127.0.0.1:{server.server_port}"
    attached_url, detached_url = origin + "/attached", origin + "/detached"

    def check_preflight(client, scenario):
        reply = client.call("tools/call", {"name": "see", "arguments": {"mode": "typo"}})
        result = (reply or {}).get("result", {})
        text = json.dumps(result)
        check(f"{scenario}: invalid command reveals no previous page",
              result.get("isError") is True and "unknown mode" in text
              and "current page state" not in text and origin not in text and "Attach drift" not in text,
              text[:300])

    def page_readback(client):
        text = client.tool("act", {"action": "eval", "format": "json",
                                  "js": "({href:location.href,marker:document.body.dataset.marker})"})
        try:
            return json.loads(text)
        except ValueError:
            return {"error": text[:300]}

    chrome = subprocess.Popen(
        [CHROME, f"--user-data-dir={USERHOME}/.config/chromium", "--profile-directory=Default",
         "--remote-debugging-port=0", "--headless=new", "--no-first-run",
         "--no-default-browser-check", "about:blank"],
        env=clean_env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    m = None
    try:
        port_file = os.path.join(USERHOME, ".config", "chromium", "DevToolsActivePort")
        for _ in range(100):
            if os.path.exists(port_file):
                break
            time.sleep(0.1)
        check("scratch chromium exposes DevToolsActivePort", os.path.exists(port_file))

        # Phase 1: attach — the MCP session drives the scratch browser.
        write_cfg(True)
        m = Mcp()
        t = m.tool("act", {"action": "navigate", "url": attached_url})
        check("attach: nav lands in the attached browser",
              "outcome" in t and attached_url in t, t[:200])
        check("attach: no blade-owned browser was launched",
              not pids_under(BLADE_HOME), str(pids_under(BLADE_HOME)))
        before = scratch_pages()
        check("attach: scratch browser holds the page",
              attached_url in before.values(), str(before))

        actual = page_readback(m)
        check("attach: local fixture readback", actual == {"href": attached_url, "marker": "attached"}, str(actual))

        # The first valid call after switching lanes must detach and relaunch.
        write_cfg(False)
        check_preflight(m, "flip")
        t = m.tool("act", {"action": "navigate", "url": detached_url})
        check("flip: response carries the detach note",
              "detached from the attached browser" in t, t[:300])
        after = scratch_pages()
        check("flip: the attached browser was NOT navigated",
              after == before, f"{before} -> {after}")
        check("flip: relaunched on the current lane (agent browser up)",
              bool(pids_under(BLADE_HOME)), "no blade-owned browser after the flip")
        check("flip: nav landed in the new browser",
              detached_url in t, t[:300])
        actual = page_readback(m)
        check("flip: local fixture readback", actual == {"href": detached_url, "marker": "detached"}, str(actual))

        # Keep the first tab alive, so Chrome still accepts new tabs after
        # the controlled tab closes. Only close the new scratch target.
        write_cfg(True)
        opened = m.tool("state", {"op": "open-tab", "url": "about:blank"})
        if "switched to tab" not in opened:
            check("close: open a second scratch tab", False, opened[:300])
            return 1
        closing_url = origin + "/closing"
        t = m.tool("act", {"action": "navigate", "url": closing_url})
        pages = scratch_pages()
        closing = [key for key, url in pages.items() if key not in before and url == closing_url]
        check("close: attached to a distinct scratch tab",
              len(closing) == 1 and closing_url in t and not pids_under(BLADE_HOME), str(pages))
        if len(closing) != 1:
            return 1
        with urllib.request.urlopen(debug_url(f"close/{closing[0]}"), timeout=5) as response:
            response.read()
        for _ in range(50):
            time.sleep(0.05)
            pages = scratch_pages()
            if closing[0] not in pages:
                break
        check("close: original scratch browser is still open", pages == before, str(pages))
        check_preflight(m, "closed tab")
        write_cfg(False)
        check_preflight(m, "closed tab + flip")
        t = m.tool("act", {"action": "navigate", "url": detached_url})
        check("closed tab + flip: detached before recovery",
              "detached from the attached browser" in t and bool(pids_under(BLADE_HOME)), t[:300])
        after = scratch_pages()
        check("closed tab + flip: no tab opened or navigated on the old browser",
              after == before, f"{before} -> {after}")
        actual = page_readback(m)
        check("closed tab + flip: local fixture readback",
              actual == {"href": detached_url, "marker": "detached"}, str(actual))
    finally:
        if m:
            m.close()
        time.sleep(0.5)
        kill_under(WORK)
        chrome.terminate()
        try:
            chrome.wait(timeout=5)
        except Exception:
            chrome.kill()
        server.shutdown()
        server.server_close()

    print(f"\n{'OK' if failures == 0 else 'FAILED'} — {failures} failure(s)")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    parent = os.environ.get("RB_LIVE_DIR") or None
    if parent:
        parent = os.path.abspath(parent)
        os.makedirs(parent, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="rb-attach-", dir=parent) as WORK:
        USERHOME = os.path.join(WORK, "home")
        BLADE_HOME = os.path.join(WORK, "blade")
        sys.exit(main())
