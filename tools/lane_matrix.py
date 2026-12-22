#!/usr/bin/env python3
"""Cold-start matrix: 5 launches per lane, checking the stealth-critical values.

Lanes: daemon (persistent, WS), one-shot (--no-daemon, WS, own Xvfb+WM),
MCP (stdio; WebSocket by default, zero-port pipe via BLADE_TRANSPORT=pipe).
The probe checks the two things the whole stealth layer depends on: a live
WebGL context whose identity matches the machine's GPU profile (hardware
through EGL on 4.6.0 lanes, the adaptive mask on software boxes — both report
the same coherent surface), and a coherent display geometry (real decorations;
the JS geometry shells are gone in 4.6.0, so a panel-less WM truthfully reads
availHeight == height, exactly like the machine's own session).

Real lane: real-clone (isolated BLADE_HOME, BLADE_LANE=real, invisible) —
the probe checks the REAL-lane contract instead of the mask: navigator.webdriver
false, and NO GL mask (the browser's own renderer string, reported as-is).

Every lane runs on its own scratch BLADE_HOME (the agent lanes also pin
BLADE_NO_WARMING=1) and cleans up its daemon/browsers afterwards — a run never
touches the user's real data dir.

Binary under test: `BLADEBRO` env -> the repo build (`target/release/bladebro`)
-> `~/.local/bin/bladebro`; printed at startup. The real lane refuses a binary
that predates `rb` (BLADE_LANE=real would be silently ignored).

Exit 0 only when every label is clean; exit 1 when any result carries a
BAD/FAIL/LEAKED label (each labeled line above names one); exit 2 when the
binary lacks real-lane support.
"""
import json, os, shutil, signal, subprocess, sys, tempfile, time

def _resolve_blade():
    """BLADEBRO wins; otherwise prefer the repo build (a stale installed
    `bladebro` silently changes what is measured); then the user-local install."""
    env = os.environ.get("BLADEBRO")
    if env:
        return env
    repo = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    candidate = os.path.join(repo, "target", "release", "bladebro")
    if os.path.exists(candidate) and os.access(candidate, os.X_OK):
        return candidate
    return os.path.expanduser("~/.local/bin/bladebro")


BLADE = _resolve_blade()
PROBE = ("(function(){var o={};try{var c=document.createElement('canvas');var g=c.getContext('webgl');"
         "if(g){var e=g.getExtension('WEBGL_debug_renderer_info');"
         "o.gl=e?g.getParameter(e.UNMASKED_RENDERER_WEBGL):'no-ext';o.exts=g.getSupportedExtensions().length;"
         "o.maxc=g.getParameter(35661);}else{o.gl='NULL';}}catch(err){o.gl='ERR:'+err.message;}"
         "o.ah=screen.availHeight;o.h=screen.height;o.ow=window.outerWidth;o.iw=window.innerWidth;"
         "o.wd=String(navigator.webdriver);return JSON.stringify(o);})()")


def parse_result(payload):
    """`result: <compact JSON>` — the value is the rest of that ONE line.
    The driver may append `note:` lines (a returned string containing JSON
    gets one), and they are not part of the value; the next line is not
    JSON. A value that is itself a JSON string is unwrapped once more."""
    for line in payload.splitlines():
        if line.startswith("result: "):
            j = json.loads(line[len("result: "):])
            if isinstance(j, str):
                j = json.loads(j)
            return j
    raise ValueError(f"no result line in payload: {payload[:120]!r}")


def classify(j):
    ok = []
    gl = j.get("gl", "")
    # Identity: the lane must never end up on a software renderer, and it must
    # report a real renderer. On this machine (the captured Intel profile) the
    # strict 36-extension / maxc-64 assertions apply; on another vendor's box
    # the lane reports that vendor's real renderer — hardware through EGL
    # (4.6.0) or the adaptive mask replaying the *detected* profile — so the
    # gate there is "not software, real renderer string".
    lowered = gl.lower()
    if any(s in lowered for s in ("llvmpipe", "swiftshader", "softpipe", "software")):
        ok.append(f"GL-BAD({gl[:40]},exts={j.get('exts')},maxc={j.get('maxc')})")
    elif gl.startswith("ANGLE (Intel") and j.get("exts") == 36 and j.get("maxc") == 64:
        ok.append("gl-intel")
    elif gl.startswith("ANGLE (") and (j.get("exts") or 0) > 0:
        ok.append(f"gl-hw({gl[:26]})")
    else:
        ok.append(f"GL-BAD({gl[:40]},exts={j.get('exts')},maxc={j.get('maxc')})")
    # Work area: after the 4.6.0 removal of the availHeight shell, the honest
    # value on a panel-less WM is availHeight == height (measured: stock
    # Chromium on the same Xvfb and the machine's real niri session both read
    # 1080/1080 — xfwm4 re-publishes the full-screen area). The old `>= 16`
    # assertion was only satisfiable by the removed mask. A real panel
    # reservation (>= 16px) stays valid; slivers and impossible values stay bad.
    h, ah = j.get("h", 0), j.get("ah", 0)
    if 0 < ah <= h and (ah == h or h - ah >= 16):
        ok.append("workarea")
    else:
        ok.append(f"WORKAREA-BAD({ah}/{h})")
    if j.get("ow", 0) > j.get("iw", 0):
        ok.append("decorations")
    else:
        ok.append(f"DECOR-BAD({j.get('ow')}/{j.get('iw')})")
    if j.get("wd") == "false":
        ok.append("webdriver")
    else:
        ok.append(f"WD-BAD({j.get('wd')})")
    return ok


def classify_real(j):
    """Real-lane contract: no mask, no automation flag. The GL string must
    be whatever the browser itself reports — or its honest absence. The one
    thing that fails here is the claimed Intel mask ever appearing."""
    ok = []
    gl = j.get("gl", "")
    if gl.startswith("ANGLE (Intel"):
        ok.append(f"MASK-LEAKED({gl[:40]})")
    elif "NULL" in gl or gl.startswith("ERR"):
        # Headless GL support is an environment property — stock Chromium
        # reports exactly the same on this box; the oracle's real-lane gate
        # proves bladebro-real matches stock on every key.
        ok.append("gl-null(env)")
    else:
        ok.append(f"no-mask({gl[:26]})")
    if j.get("wd") == "false":
        ok.append("webdriver")
    else:
        ok.append(f"WD-BAD({j.get('wd')})")
    return ok


def _bad(res):
    """Any defect label fails the matrix run (see __main__ exit code)."""
    return any(tag in res for tag in ("BAD", "FAIL", "LEAKED"))


def lane_real(rounds=5):
    """Real-browser lane, clone mechanism, invisible (no display needed):
    isolated BLADE_HOME + BLADE_LANE=real against a synthetic source profile."""
    out = []
    home = tempfile.mkdtemp(prefix="blade-rb-home-")
    src = tempfile.mkdtemp(prefix="blade-rb-src-")
    os.makedirs(os.path.join(src, "Default"), exist_ok=True)
    with open(os.path.join(src, "Default", "Preferences"), "w") as f:
        f.write("{}")
    # The Linux release runner installs Chrome, while many workstations
    # install Chromium. Pin the requested binary without requiring either
    # brand to have an existing profile. Always clone the synthetic source.
    cfg = {"enabled": True, "mode": "clone", "profile": src, "visible": False}
    chrome = os.environ.get("CHROME_PATH")
    if chrome:
        cfg["binary"] = shutil.which(chrome) or chrome
    with open(os.path.join(home, "realbrowser.json"), "w") as f:
        json.dump(cfg, f)
    env = dict(os.environ)
    env["BLADE_HOME"] = home
    env["BLADE_LANE"] = "real"
    env.pop("BLADE_PROFILE_DIR", None)
    env.pop("BLADE_FRESH", None)
    env.pop("DISPLAY", None)
    env.pop("WAYLAND_DISPLAY", None)
    try:
        for i in range(rounds):
            t0 = time.time()
            subprocess.run([BLADE, "stop"], env=env, stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, timeout=60)
            rn = subprocess.run([BLADE, "nav", "https://example.com/", "--json"], env=env,
                                capture_output=True, text=True, timeout=240)
            if rn.returncode != 0:
                out.append((i + 1, f"NAV-FAIL {rn.stdout[-120:]} {rn.stderr[-120:]}"))
                continue
            r2 = subprocess.run([BLADE, "act", "eval", PROBE, "--json"], env=env,
                                capture_output=True, text=True, timeout=120)
            try:
                payload = json.loads(r2.stdout.strip().splitlines()[-1])
                j = parse_result(payload["text"])
            except Exception as e:
                out.append((i + 1, f"PARSE-FAIL {e} {r2.stdout[-120:]}"))
                continue
            out.append((i + 1, " ".join(classify_real(j)) + f" [{time.time()-t0:.1f}s]"))
    finally:
        subprocess.run([BLADE, "stop"], env=env, stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, timeout=60)
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(src, ignore_errors=True)
    return out


def agent_env(home):
    """The agent lanes pin BLADE_LANE=agent: a live real-browser config
    (`rb on`) would otherwise silently redirect these runs to the user's own
    browser and every mask assertion would measure the wrong lane.

    Scratch BLADE_HOME + no warming: without a home every run drives its CLI
    daemon on the user's real data dir — test session profiles and a leftover
    daemon in `~/.blade` (found live 2026-09-26); no warming keeps the cold
    timings deterministic and offline-safe."""
    env = dict(os.environ)
    env["BLADE_LANE"] = "agent"
    env["BLADE_HOME"] = home
    env["BLADE_NO_WARMING"] = "1"
    return env


def lane_home():
    return tempfile.mkdtemp(prefix="blade-matrix-home-")


def cleanup_lane(home, env):
    """Stop the lane's daemon and sweep any browser children it left (MCP
    lanes are killed, so their browser/Xvfb can outlive the parent briefly).
    Wait for the swept processes to die before deleting the home — a dying
    Chromium can re-create its user-data-dir during shutdown writes."""
    subprocess.run([BLADE, "stop"], env=env, stdout=subprocess.DEVNULL,
                   stderr=subprocess.DEVNULL, timeout=60)
    for pid in _pids_under(home):
        try:
            os.kill(pid, signal.SIGTERM)
        except Exception:
            pass
    end = time.time() + 5
    while time.time() < end and _pids_under(home):
        time.sleep(0.2)
    for _ in range(3):
        shutil.rmtree(home, ignore_errors=True)
        if not os.path.exists(home):
            break
        time.sleep(0.2)


def _pids_under(home):
    out = []
    for pid in os.listdir("/proc"):
        if not pid.isdigit():
            continue
        try:
            cmd = open(f"/proc/{pid}/cmdline", "rb").read().decode("utf8", "ignore").replace("\x00", " ")
        except Exception:
            continue
        if home in cmd and "chrome_crashpad" not in cmd and "--type=" not in cmd:
            out.append(int(pid))
    return out


def lane_daemon(rounds=5):
    home = lane_home()
    env = agent_env(home)
    try:
        return _lane_daemon_rounds(rounds, env)
    finally:
        cleanup_lane(home, env)


def _lane_daemon_rounds(rounds, env):
    out = []
    for i in range(rounds):
        t0 = time.time()
        subprocess.run([BLADE, "stop"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60)
        r = subprocess.run([BLADE, "nav", "https://example.com/", "--json"], env=env,
                           capture_output=True, text=True, timeout=240)
        r2 = subprocess.run([BLADE, "act", "eval", PROBE, "--json"], env=env,
                            capture_output=True, text=True, timeout=120)
        try:
            payload = json.loads(r2.stdout.strip().splitlines()[-1])
            j = parse_result(payload["text"])
        except Exception as e:
            out.append((i + 1, f"PARSE-FAIL {e} {r2.stdout[-120:]}"))
            continue
        out.append((i + 1, " ".join(classify(j)) + f" [{time.time()-t0:.1f}s]"))
    return out


def lane_oneshot(rounds=5):
    home = lane_home()
    env = agent_env(home)
    try:
        return _lane_oneshot_rounds(rounds, env)
    finally:
        cleanup_lane(home, env)


def _lane_oneshot_rounds(rounds, env):
    out = []
    for i in range(rounds):
        t0 = time.time()
        r2 = subprocess.run([BLADE, "--no-daemon", "act", "eval", PROBE, "--json"], env=env,
                            capture_output=True, text=True, timeout=300)
        try:
            payload = json.loads(r2.stdout.strip().splitlines()[-1])
            j = parse_result(payload["text"])
        except Exception as e:
            out.append((i + 1, f"PARSE-FAIL {e} {r2.stdout[-120:]}"))
            continue
        out.append((i + 1, " ".join(classify(j)) + f" [{time.time()-t0:.1f}s]"))
    return out


def mcp_call(proc, msg, want_id):
    assert proc.stdin is not None and proc.stdout is not None
    proc.stdin.write(json.dumps(msg) + "\n")
    proc.stdin.flush()
    end = time.time() + 180
    while time.time() < end:
        line = proc.stdout.readline()
        if not line:
            break
        try:
            m = json.loads(line)
        except Exception:
            continue
        if m.get("id") == want_id:
            return m
    return None


def lane_mcp(rounds=5, tool="act", env_extra=None):
    home = lane_home()
    env = agent_env(home)
    if env_extra:
        env.update(env_extra)
    try:
        return _lane_mcp_rounds(rounds, tool, env)
    finally:
        cleanup_lane(home, env)


def _lane_mcp_rounds(rounds, tool, env):
    out = []
    for i in range(rounds):
        t0 = time.time()
        proc = subprocess.Popen([BLADE, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, text=True, bufsize=1, env=env)
        assert proc.stdin is not None and proc.stdout is not None
        try:
            mcp_call(proc, {"jsonrpc": "2.0", "id": 1, "method": "initialize",
                            "params": {"protocolVersion": "2024-11-05", "capabilities": {},
                                       "clientInfo": {"name": "cold", "version": "1"}}}, 1)
            proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
            proc.stdin.flush()
            r = mcp_call(proc, {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                                "params": {"name": tool,
                                           "arguments": {"action": "navigate", "url": "https://example.com/"}}}, 2)
            r2 = mcp_call(proc, {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                                 "params": {"name": tool,
                                            "arguments": {"action": "eval", "js": PROBE}}}, 3)
            txt = json.dumps(r2)
            if r2 is None:
                raise RuntimeError("no response")
            payload = r2["result"]["content"][0]["text"]
            j = parse_result(payload)
            out.append((i + 1, " ".join(classify(j)) + f" [{time.time()-t0:.1f}s]"))
        except Exception as e:
            out.append((i + 1, f"FAIL {e}"))
        finally:
            # Graceful close: EOF shuts the MCP down, and it shuts its
            # browser down with it. SIGKILL would orphan the browser (the
            # next round's launch reaps it, but the last round's would
            # linger past the run and re-create its profile dirs mid-dying).
            try:
                proc.stdin.close()
            except Exception:
                pass
            try:
                proc.wait(timeout=30)
            except Exception:
                proc.kill()
    return out


def require_real_lane_support():
    """The real lane is forced via BLADE_LANE=real. A binary that predates the
    real-browser lane ignores that variable and the matrix would silently
    measure the AGENT lane against the real-lane contract. Refuse instead."""
    try:
        r = subprocess.run([BLADE, "help", "--json"], capture_output=True,
                           text=True, timeout=60)
        ok = r.returncode == 0 and '"rb"' in r.stdout
    except Exception:
        ok = False
    if not ok:
        sys.stderr.write(
            f"FATAL: {BLADE} does not support the real-browser lane (`rb` missing) — "
            "BLADE_LANE=real would be ignored and the AGENT lane measured. "
            "Set BLADEBRO to the build under test.\n")
        sys.exit(2)


if __name__ == "__main__":
    lane = sys.argv[1] if len(sys.argv) > 1 else "all"
    rounds = int(sys.argv[2]) if len(sys.argv) > 2 else 5
    print(f"bladebro under test: {BLADE}")
    if lane in ("real", "all"):
        require_real_lane_support()
    bad = 0

    def show(name, res_list):
        global bad
        print(f"== {name}")
        for n, res in res_list:
            print(f"  #{n}: {res}")
            bad += _bad(res)

    if lane in ("daemon", "all"):
        show("daemon lane", lane_daemon(rounds))
    if lane in ("oneshot", "all"):
        show("one-shot lane", lane_oneshot(rounds))
    if lane in ("mcp", "all"):
        show("mcp (stdio, default WS) lane", lane_mcp(rounds))
    if lane in ("mcp-pipe", "all"):
        show("mcp (pipe opt-in) lane", lane_mcp(rounds, env_extra={"BLADE_TRANSPORT": "pipe"}))
    if lane in ("real", "all"):
        show("real lane (clone, isolated home, invisible)", lane_real(rounds))

    if bad:
        sys.stderr.write(f"LANE MATRIX: {bad} bad result(s) - the labeled lines above name each one\n")
        sys.exit(1)
