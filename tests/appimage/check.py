"""Checks the AppImage from the outside. See `run`."""

import base64
import errno
import hashlib
import http.server
import json
import os
import pathlib
import signal
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

RESULTS = pathlib.Path("/results")
DISPLAY = ":7"
# The start of the AppImage sets these. They name files and do not change how another program runs.
HARMLESS = {"APPDIR", "APPIMAGE", "ARGV0", "OWD"}
WEBUI = 18090
UNTRUSTED = 18091
# By its place on the keyboard. For the name, xdotool holds Alt too on Fedora.
F1 = "67"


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
    subprocess.run(["import", "-display", DISPLAY, "-window", "root", RESULTS / f"{name}.png"], check=True)


def program_id():
    """The program itself, not the start of the AppImage that waits for it."""
    for folder in pathlib.Path("/proc").glob("[0-9]*"):
        try:
            if program_file((folder / "maps").read_text()):
                return int(folder.name)
        except OSError:
            pass
    return None


def program_file(maps):
    """The link `exe` would be simpler, but with Rosetta it leads to Rosetta."""
    files = (line.split(None, 5)[5] for line in maps.splitlines() if len(line.split(None, 5)) == 6)
    return next((file for file in files if file.endswith("/usr/bin/millrace")), None)


def password_hash(password):
    """The WebUI does not start without a password."""
    salt = os.urandom(16)
    key = hashlib.pbkdf2_hmac("sha512", password.encode(), salt, 100000)
    return f"{base64.b64encode(salt).decode()}:{base64.b64encode(key).decode()}"


def tracker_message(torrent):
    address = f"http://127.0.0.1:{WEBUI}/api/v2/torrents/trackers?hash={torrent}"
    try:
        with urllib.request.urlopen(address, timeout=5) as answer:
            trackers = [entry for entry in json.load(answer) if entry["url"].startswith("https")]
            # The tracker has a message once every address of this computer has one, but the first will do.
            messages = [entry["msg"] for tracker in trackers for entry in [tracker, *tracker["endpoints"]]]
            return next((text for text in messages if text and "skipping" not in text), "")
    except OSError:
        return ""


def serve_untrusted(folder):
    """A tracker with a certificate that nobody has signed."""
    files = ["-keyout", folder / "key", "-out", folder / "certificate"]
    names = ["-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"]
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", *names, *files], check=True, capture_output=True)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(folder / "certificate", folder / "key")
    server = http.server.ThreadingHTTPServer(("127.0.0.1", UNTRUSTED), http.server.BaseHTTPRequestHandler)
    server.handle_error = lambda *_: None
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()


def variables(text):
    return dict(line.split("=", 1) for line in text.split("\0") if "=" in line)


def startable(image, folder):
    """Rosetta on a Mac refuses the mark that an AppImage has in its header. A copy without it is otherwise the same."""
    try:
        subprocess.run([image, "--appimage-version"], capture_output=True)
        return image
    except OSError as error:
        if error.errno != errno.ENOEXEC:
            raise
    data = bytearray(pathlib.Path(image).read_bytes())
    data[8:11] = bytes(3)
    copy = folder / pathlib.Path(image).name
    copy.write_bytes(data)
    copy.chmod(0o755)
    print("note    this system does not start the file as it is, so this checks a copy without the mark of an AppImage")
    return str(copy)


def main():
    root = pathlib.Path(tempfile.mkdtemp())
    image = startable(sys.argv[1], root)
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
        f"[WebUI]\nEnabled=true\nLocalHostAuth=false\nPort={WEBUI}\nAddress=127.0.0.1\n"
        f'Password_PBKDF2="@ByteArray({password_hash("not used")})"\n'
        f"[AutoRun]\nOnTorrentAdded\\Enabled=true\nOnTorrentAdded\\Program={child} torrent\n"
    )
    log = root / "profile/millrace/data/logs/millrace.log"
    read_log = lambda: log.read_text() if log.exists() else ""

    given = {
        "PATH": os.environ["PATH"], "HOME": str(root), "DISPLAY": DISPLAY, "LANG": "de_DE.UTF-8",
        "XDG_DATA_DIRS": f"{root}/share:/usr/local/share:/usr/share", "GTK_A11Y": "none", "GSETTINGS_BACKEND": "memory",
    }
    version = subprocess.run([image, "--version"], env=given, capture_output=True, text=True)
    mounts = version.returncode == 0 and "FUSE" not in version.stderr
    print(("ok      it mounts itself: " if mounts else "note    it does not mount here: ") + (version.stdout + version.stderr).strip())
    unpacked = subprocess.run([image, "--appimage-extract-and-run", "--version"], env=given, capture_output=True, text=True)
    if "Millrace" not in unpacked.stdout and "millrace" not in unpacked.stdout:
        raise SystemExit(f"FAILED: it does not run unpacked: {unpacked.stderr}")
    ok("it runs unpacked, for systems without FUSE")
    start = [image] if mounts else [image, "--appimage-extract-and-run"]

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
    folder = program_file(maps).removesuffix("/usr/bin/millrace")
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
    subprocess.run(["xdotool", "windowfocus", window, "sleep", "1", "key", F1], env=environment, check=True, stderr=subprocess.DEVNULL)
    check_child("browser", "by GTK for a link")
    time.sleep(2)
    picture("window")

    subprocess.run(["xdotool", "key", "ctrl+o"], env=environment, check=True, stderr=subprocess.DEVNULL)
    time.sleep(3)
    picture("file-dialog")
    subprocess.run(["xdotool", "key", "Escape"], env=environment, check=True, stderr=subprocess.DEVNULL)

    # Our own HTTP client finds the certificates by itself. libtorrent uses OpenSSL, which our code has to help.
    subprocess.run([*start, *options, "https://releases.ubuntu.com/24.04/no-such-file.torrent"], env=given, capture_output=True)
    wait_for("an answer over HTTPS", lambda: "not found at the server (404)" in read_log())
    ok("HTTPS works in the program")
    message = wait_for("an answer of the tracker", lambda: tracker_message("a" * 40))
    if "certificate" in message.lower():
        raise SystemExit(f"FAILED: libtorrent does not trust the tracker: {message}")
    ok(f"HTTPS works in libtorrent, the tracker says: {message}")

    # Otherwise the answer above would prove nothing about the certificates.
    serve_untrusted(root)
    add = [*start, *options, magnet.replace("a" * 40, "b" * 40).split("&tr=")[0] + f"&tr=https%3A%2F%2Flocalhost%3A{UNTRUSTED}%2Fannounce"]
    subprocess.run(add, env=given, capture_output=True)
    message = wait_for("an answer about the untrusted tracker", lambda: tracker_message("b" * 40))
    if "certificate" not in message.lower():
        raise SystemExit(f"FAILED: libtorrent does not check certificates: {message}")
    ok(f"libtorrent refuses a certificate that nobody signed: {message}")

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
