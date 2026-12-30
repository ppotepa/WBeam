#!/usr/bin/env python3
"""Stands in for systemctl --user and journalctl in try-panel.sh: one unit, really started."""
import os
import re
import shlex
import signal
import subprocess
import sys
import time
import uuid
from pathlib import Path

runtime = Path(f"/run/user/{os.getuid()}")
state = runtime / "systemctl"
unit = Path.home() / ".config/systemd/user/wbeam-daemon.service"


def read(name):
    try:
        return (state / name).read_text().strip()
    except OSError:
        return ""


def running():
    pid = read("pid")
    if not pid:
        return False
    try:
        # A process that ended and was not collected yet is not running.
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] != "Z"
    except OSError:
        return False


def start():
    if running():
        return
    env = dict(line.split("=", 1) for line in (runtime / "try/session.env").read_text().splitlines() if "=" in line)
    command = None
    for line in unit.read_text().splitlines():
        key, _, value = line.partition("=")
        # As systemd reads it: %t is the user's runtime directory, %% a percent sign.
        value = re.sub("%([%t])", lambda found: str(runtime) if found[1] == "t" else "%", value)
        if key == "ExecStart":
            command = shlex.split(value)
        elif key == "Environment" and value:
            name, _, setting = shlex.split(value)[0].partition("=")
            env[name] = setting
    # A package is built with its version; here the installed one stands for that.
    version = Path(env["WBEAM_ROOT"], "VERSION.txt").read_text()
    env["WBEAM_BUILD_REV"] = version.partition("WBEAM_VERSION=")[2].split()[0]
    log = open(runtime / "try/service.log", "ab")
    child = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
    (state / "pid").write_text(str(child.pid))
    (state / "invocation").write_text(uuid.uuid4().hex)


def stop():
    if running():
        os.killpg(int(read("pid")), signal.SIGTERM)
        deadline = time.monotonic() + 10
        while running() and time.monotonic() < deadline:
            time.sleep(0.1)
    (state / "pid").unlink(missing_ok=True)


def main():
    if sys.argv[0].endswith("journalctl"):
        print("\n".join((runtime / "try/service.log").read_text(errors="replace").splitlines()[-200:]))
        return 0
    args = [a for a in sys.argv[1:] if a not in ("--user", "--no-block")]
    state.mkdir(exist_ok=True)
    with open(state / "calls", "a") as calls:
        calls.write(" ".join(sys.argv[1:]) + "\n")
    verb = args[0]
    if verb == "show":
        # A service that ended by itself is one that systemd is about to start again.
        ended = (state / "pid").exists() and not running()
        values = {
            "LoadState": "loaded" if unit.exists() else "not-found",
            "ActiveState": "active" if running() else "activating" if ended else "inactive",
            "SubState": "running" if running() else "auto-restart" if ended else "dead",
            "UnitFileState": "enabled" if (state / "enabled").exists() else "disabled" if unit.exists() else "",
            "InvocationID": read("invocation"),
        }
        for name in args[2].split(","):
            print(values[name] if "--value" in args else f"{name}={values[name]}")
    elif verb == "is-active":
        print("active" if running() else "inactive")
        return 0 if running() else 3
    elif verb == "is-enabled":
        print("enabled" if (state / "enabled").exists() else "disabled")
    elif verb == "enable":
        (state / "enabled").touch()
    elif verb == "disable":
        (state / "enabled").unlink(missing_ok=True)
    elif verb == "start":
        if not unit.exists():
            print("Unit wbeam-daemon.service not found.", file=sys.stderr)
            return 5
        start()
    elif verb == "stop":
        stop()
    elif verb == "restart":
        stop()
        start()
    return 0


sys.exit(main())
