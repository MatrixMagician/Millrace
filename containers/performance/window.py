#!/usr/bin/env python3
"""Compares the memory of the windows of millrace and qbittorrent with 10,000 stopped torrents, as section 9 of the spec asks.

usage: window.py <millrace> [torrents] [rounds]. Runs inside the image of upstream-gui.Containerfile.
"""
import base64, hashlib, os, shutil, statistics, subprocess, time
from pathlib import Path

import webapi
from webapi import COUNT, MILLRACE, PORT, ROOT, ROUNDS

DISPLAY = ":99"


def password_hash(password):
    """The WebUI of a window does not start without a password."""
    salt = os.urandom(16)
    key = hashlib.pbkdf2_hmac("sha512", password.encode(), salt, 100000)
    return f"{base64.b64encode(salt).decode()}:{base64.b64encode(key).decode()}"


def memory(program):
    """All that is resident, and the part of it that belongs to no file."""
    lines = Path(f"/proc/{program.pid}/status").read_text().splitlines()
    values = {line.split(":")[0]: int(line.split()[1]) / 1024 for line in lines if line.startswith("Rss") or line.startswith("VmRSS")}
    return values["VmRSS"], values["RssAnon"]


def window_sizes():
    """Of the windows on the screen that are large enough to be a main window."""
    tree = subprocess.run(["xwininfo", "-root", "-tree"], capture_output=True, text=True, check=True).stdout
    sizes = []
    for line in tree.splitlines():
        size = next((word.split("+")[0] for word in line.split() if "x" in word and word[0].isdigit() and "+" in word), None)
        if size and line.strip().startswith("0x"):
            number = line.split()[0]
            state = subprocess.run(["xwininfo", "-id", number], capture_output=True, text=True).stdout
            if "IsViewable" in state and min(map(int, size.split("x"))) > 300:
                sizes.append(size)
    return sizes


def measure(command, variables):
    os.environ.update(variables)
    program, api, *_ = webapi.start(command)
    webapi.wait_for(api, COUNT)
    time.sleep(20)
    sizes = window_sizes()
    assert sizes, "there is no window"
    resident, anonymous = memory(program)
    webapi.stop(program)
    for name in variables:
        del os.environ[name]
    return {"resident MiB": resident, "without files MiB": anonymous}, sizes


def main():
    shutil.rmtree(ROOT, ignore_errors=True)
    config = ROOT / "upstream/qBittorrent/config"
    config.mkdir(parents=True)
    (config / "qBittorrent.conf").write_text(
        "[LegalNotice]\nAccepted=true\n\n[Preferences]\nWebUI\\Enabled=true\nWebUI\\LocalHostAuth=false\n"
        f"WebUI\\Port={PORT}\nWebUI\\Password_PBKDF2=\"@ByteArray({password_hash('not used')})\"\n\n"
        "[BitTorrent]\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\nSession\\QueueingSystemEnabled=false\n\n"
        "[Network]\nPortForwardingEnabled=false\n")
    os.environ.update(DISPLAY=DISPLAY, QT_QPA_PLATFORM="xcb", GDK_BACKEND="x11", GTK_A11Y="none", LANG="C.UTF-8")
    subprocess.Popen(["Xvfb", DISPLAY, "-screen", "0", "1920x1080x24"], stderr=subprocess.DEVNULL)
    while not Path(f"/tmp/.X11-unix/X{DISPLAY[1:]}").exists():
        time.sleep(0.05)

    upstream = ["qbittorrent", f"--profile={ROOT}/upstream", "--no-splash"]
    program, api, *_ = webapi.start(upstream)
    for first in range(0, COUNT, 200):
        api.add(range(first, min(first + 200, COUNT)))
    webapi.wait_for(api, COUNT)
    time.sleep(5)
    webapi.stop(program)
    print("profile made", flush=True)
    result = subprocess.run([MILLRACE, f"--profile={ROOT}/millrace", f"--import-profile={ROOT}/upstream"],
                            capture_output=True, text=True, stdin=subprocess.DEVNULL)
    print("import", result.returncode, (result.stdout + result.stderr).strip()[-300:], flush=True)
    millrace = [MILLRACE, f"--profile={ROOT}/millrace", "--no-splash"]
    # Without a GPU, GTK draws with OpenGL in software, which takes memory that a GPU's driver would not.
    ways = {"upstream": (upstream, {}), "millrace": (millrace, {}), "millrace, cairo": (millrace, {"GSK_RENDERER": "cairo"})}
    results = {name: [] for name in ways}
    for number in range(ROUNDS):
        for name, (command, variables) in ways.items():
            values, sizes = measure(command, variables)
            results[name].append(values)
            print(number, name, {key: round(value, 1) for key, value in values.items()}, "windows", sizes, flush=True)
    for key in results["upstream"][0]:
        middle = {name: statistics.median(run[key] for run in runs) for name, runs in results.items()}
        for name, value in middle.items():
            print(f"{key:<20}{name:<18}{value:>8.1f}{value / middle['upstream']:>7.2f}")


if __name__ == "__main__":
    main()
