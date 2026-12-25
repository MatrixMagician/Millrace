"""Checks the AppImage from the outside. See `run`."""

import http.server
import os
import pathlib
import platform
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

IMAGE = sys.argv[1]
RESULTS = pathlib.Path("/results")
DISPLAY = ":7"
# The start of the AppImage sets these. They name files and do not change how another program runs.
HARMLESS = {"APPDIR", "APPIMAGE", "ARGV0", "OWD"}
PAGE = "https://github.com/qbittorrent/qBittorrent"


def wait_for(what, check, seconds=60):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if found := check():
            return found
        time.sleep(0.2)
    raise SystemExit(f"FAILED: {what}")


def ok(text):
    print(f"ok      {text}", flush=True)


def windows(title):
    command = ["xdotool", "search", "--onlyvisible", "--name", title]
    return subprocess.run(command, env={**os.environ, "DISPLAY": DISPLAY}, capture_output=True, text=True).stdout.split()


def picture(name):
    file = RESULTS / f"{platform.freedesktop_os_release()['ID']}-{name}.png"
    subprocess.run(["import", "-display", DISPLAY, "-window", "root", file], check=True)


def program_id():
    """The program itself, not the start of the AppImage that waits for it."""
    for folder in pathlib.Path("/proc").glob("[0-9]*"):
        try:
            if os.readlink(folder / "exe").endswith("/usr/bin/millrace"):
                return int(folder.name)
        except OSError:
            pass
    return None


def variables(text):
    return dict(line.split("=", 1) for line in text.split("\0") if "=" in line)


def main():
    root = pathlib.Path(tempfile.mkdtemp())
    subprocess.Popen(["Xvfb", DISPLAY, "-screen", "0", "1280x800x24"], stderr=subprocess.DEVNULL)
    wait_for("the X server", lambda: pathlib.Path(f"/tmp/.X11-unix/X{DISPLAY[1:]}").exists())

    # What we start, with a program that needs libraries of the system.
    child = root / "child"
    child.write_text(
        '#!/bin/sh\nout=$(dirname "$0")/child-$1\n'
        'python3 -c "import ssl, sqlite3" 2>"$out.errors" && echo yes >"$out.python"\n'
        'cat /proc/self/environ >"$out.partial" && mv "$out.partial" "$out.variables"\n'
    )
    child.chmod(0o755)
    applications = root / "share/applications"
    applications.mkdir(parents=True)
    entry = f"[Desktop Entry]\nType=Application\nName=Browser\nExec={child} browser %u\nMimeType=x-scheme-handler/https;\n"
    (applications / "browser.desktop").write_text(entry)
    (applications / "mimeapps.list").write_text("[Default Applications]\nx-scheme-handler/https=browser.desktop\n")

    config = root / "profile/millrace/config"
    config.mkdir(parents=True)
    (config / "millrace.conf").write_text(
        "[BitTorrent]\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\n"
        "[Preferences]\nGeneral\\Locale=de\n"
        f"[AutoRun]\nOnTorrentAdded\\Enabled=true\nOnTorrentAdded\\Program={child} torrent\n"
    )
    log = root / "profile/millrace/data/logs/millrace.log"
    read_log = lambda: log.read_text() if log.exists() else ""

    given = {
        "PATH": os.environ["PATH"], "HOME": str(root), "DISPLAY": DISPLAY, "LANG": "C.UTF-8", "LANGUAGE": "de",
        "XDG_DATA_DIRS": f"{root}/share:/usr/local/share:/usr/share", "GTK_A11Y": "none", "GSETTINGS_BACKEND": "memory",
    }
    version = subprocess.run([IMAGE, "--version"], env=given, capture_output=True, text=True)
    mounts = version.returncode == 0 and "FUSE" not in version.stderr
    print(("ok      it mounts itself: " if mounts else "note    it does not mount here: ") + (version.stdout + version.stderr).strip())
    start = [IMAGE] if mounts else [IMAGE, "--appimage-extract-and-run"]

    magnet = "magnet:?xt=urn:btih:" + "a" * 40 + "&dn=example&tr=https%3A%2F%2Ftorrent.ubuntu.com%2Fannounce"
    options = [f"--profile={root}/profile", "--confirm-legal-notice", "--no-splash", "--skip-dialog=true"]
    errors = root / "errors"
    with errors.open("w") as output:
        program = subprocess.Popen([*start, *options, magnet], env=given, stdout=output, stderr=output)
    wait_for("the session starts", lambda: "Peer ID" in read_log() or program.poll() is not None)
    if program.poll() is not None:
        raise SystemExit(f"FAILED: it ended\n{errors.read_text()}")
    window = wait_for("the window", lambda: windows("Millrace"))[-1]
    ok("the window opens")

    maps = pathlib.Path(f"/proc/{program_id()}/maps").read_text()
    files = {line.split(None, 5)[5] for line in maps.splitlines() if len(line.split(None, 5)) == 6 and "/" in line}
    folder = os.readlink(f"/proc/{program_id()}/exe").removesuffix("/usr/bin/millrace")
    from_image = {pathlib.Path(file).name for file in files if file.startswith(folder)}
    from_system = {pathlib.Path(file).name for file in files if not file.startswith(folder) and ".so" in file}
    for name in ["libgtk-4.so", "libglib-2.0.so", "libpango-1.0.so", "libssl.so"]:
        if not any(file.startswith(name) for file in from_image):
            raise SystemExit(f"FAILED: {name} does not come from the AppImage")
    if not any(file.startswith("libc.so") for file in from_system):
        raise SystemExit("FAILED: glibc does not come from the system")
    ok(f"{len(from_image)} files from the AppImage, from the system: {' '.join(sorted(from_system))}")

    def check_child(name, how):
        file = root / f"child-{name}.variables"
        wait_for(f"a program starts {how}", file.exists)
        seen = variables(file.read_text())
        extra = {key: value for key, value in seen.items() if given.get(key) != value}
        # The shell sets the first ones. GLib and GTK tell which desktop entry and which window it was started from.
        expected = HARMLESS | {"PWD", "SHLVL", "_", "OLDPWD", "PARENT_WINDOW_ID"}
        is_expected = lambda key: key in expected or key.startswith("GIO_LAUNCHED")
        extra = {key: value for key, value in extra.items() if not is_expected(key)}
        lost = given.keys() - seen.keys()
        if extra or lost:
            raise SystemExit(f"FAILED: a program started {how} has other variables: {extra}, without {lost}")
        if not (root / f"child-{name}.python").exists():
            raise SystemExit("FAILED: Python does not run: " + (root / f"child-{name}.errors").read_text())
        ok(f"a program started {how} has the variables of the user, and Python runs in it")

    check_child("torrent", "for a new torrent")
    environment = {**os.environ, "DISPLAY": DISPLAY}
    subprocess.run(["xdotool", "windowfocus", window, "key", "F1"], env=environment, check=True, stderr=subprocess.DEVNULL)
    check_child("browser", "by GTK for a link")
    time.sleep(2)
    picture("window")

    # One with our own HTTP client, one with that of libtorrent, which uses OpenSSL.
    subprocess.run([*start, *options, "https://releases.ubuntu.com/24.04/no-such-file.torrent"], env=given, capture_output=True)
    answer = wait_for("an answer over HTTPS", lambda: [line for line in read_log().splitlines() if "no-such-file" in line and "404" in line or "Not Found" in line or "not found" in line])
    ok(f"HTTPS of the program: {answer[-1]}")

    os.kill(program_id(), signal.SIGSEGV)
    wait_for("the dialog about the crash", lambda: windows("Absturzinformationen"))
    time.sleep(1)
    picture("crash")
    report = errors.read_text()
    if "Caught signal: SIGSEGV" not in report or "millrace::main" not in report:
        raise SystemExit(f"FAILED: the report does not name our functions\n{report}")
    ok("a crash shows its report under a German title, with the names of functions")
    subprocess.run(["xdotool", "search", "--name", "Absturzinformationen", "key", "Escape"], env=environment, stderr=subprocess.DEVNULL)
    warnings = [line for line in report.split("Caught signal")[0].splitlines() if "WARNING" in line or "CRITICAL" in line]
    print("\n".join(["Messages of GTK:", *sorted(set(warnings))]) if warnings else "ok      GTK has no complaints")


main()
