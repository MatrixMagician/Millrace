#!/usr/bin/env python3
"""Sends the requests in cases.json to upstream and keeps its answers in recorded.json.

Runs inside the upstream image, so that the client is on the loopback interface:
    container run --rm --volume $PWD:/work --workdir /work --entrypoint python3 \
        millrace-upstream-nox:5.3.1 crates/mr-webapi/tests/upstream/record.py
"""
import gzip
import hashlib
import http.client
import json
import re
import shutil
import socket
import ssl
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).parent
PORT = 18080
# "parity-harness" with a salt of sixteen bytes 7
PASSWORD = ("BwcHBwcHBwcHBwcHBwcHBw==:"
            "qtUwKauIbYfdR5LzK553lCcfpO17JIFmPPZAQMhcjlfau5zWWdFyURF867n2x9anyPbgi4IAOXQjQfgXylSLHw==")


def boot(name, settings):
    profile = Path("/tmp/profiles") / name
    shutil.rmtree(profile, ignore_errors=True)
    config = profile / "qBittorrent/config"
    config.mkdir(parents=True)
    lines = ["[Meta]", "MigrationVersion=12", "[BitTorrent]",
             r"Session\DHTEnabled=false", r"Session\LSDEnabled=false", r"Session\PeXEnabled=false",
             "[Network]", "PortForwardingEnabled=false", "[WebUI]", f"Port={PORT}", *settings]
    (config / "qBittorrent.conf").write_text("\n".join(lines) + "\n")
    process = subprocess.Popen(["qbittorrent-nox", f"--profile={profile}", "--confirm-legal-notice"], stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL)
    for _ in range(100):
        try:
            socket.create_connection(("127.0.0.1", PORT)).close()
            return process
        except OSError:
            time.sleep(0.1)
    process.kill()
    sys.exit(f"{name}: upstream does not listen")


def end(process):
    """Upstream now and then misses the signal."""
    process.terminate()
    try:
        process.wait(10)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def encode(request, cookies):
    if "raw" in request:
        data = request["raw"].encode("latin1")
    else:
        head = request["head"]
        body = request.get("body", "").encode("latin1")
        if body and not any(line.lower().startswith(("content-length", "transfer-encoding")) for line in head):
            head = [*head, f"Content-Length: {len(body)}"]
        data = "\r\n".join([*head, "", ""]).encode("latin1") + body
    data = data.replace(b"{port}", str(PORT).encode()).replace(b"{cookie}", cookies[-1].encode())
    return re.sub(rb"\{cookie:(\d+)\}", lambda match: cookies[int(match[1]) + 1].encode(), data)


def connect(is_tls):
    connection = socket.create_connection(("127.0.0.1", PORT))
    if is_tls:
        context = ssl.create_default_context(cafile=HERE / "cert.pem")
        connection = context.wrap_socket(connection, server_hostname="localhost")
    return connection


def read_answers(connection):
    """Everything that arrives until the server closes or falls silent."""
    connection.settimeout(0.4)
    data = b""
    try:
        while chunk := connection.recv(65536):
            data += chunk
        return data, True
    except ConnectionResetError:
        return data, True
    except TimeoutError:
        return data, False


def parse(data, is_head):
    answers = []
    while data:
        head, _, data = data.partition(b"\r\n\r\n")
        status, *lines = head.decode("latin1").split("\r\n")
        headers = sorted([name.lower(), value] for name, value in (line.split(": ", 1) for line in lines))
        length = next((int(value) for name, value in headers if name == "content-length"), 0)
        body = b"" if is_head else data[:length]
        data = b"" if is_head else data[length:]
        encoding = next((value for name, value in headers if name == "content-encoding"), "")
        if encoding == "gzip" and body:
            body = gzip.decompress(body)
        answers.append({"status": status, "headers": headers, "body": body.decode("latin1")})
    return answers


def normalise(answer, is_static):
    is_file = is_static and answer["status"].startswith("HTTP/1.1 200")
    is_packed = any(name == "content-encoding" for name, _ in answer["headers"])
    kept = []
    for name, value in answer["headers"]:
        if name == "date" or (name == "content-length" and (is_file or is_packed)):
            value = "*"
        if name == "set-cookie":
            value = re.sub(r"(QBT_SID_\d+=)[^;]+", r"\1*", value)
            value = re.sub(r"expires=\w{3}, \d\d-\w{3}-\d{4} \d\d:\d\d:\d\d GMT", "expires=*", value)
        kept.append([name, value.replace(str(PORT), "{port}")])
    answer["headers"] = kept
    # Another test compares the files. They hold a random number, so even their length varies.
    if is_file:
        answer["body"] = "*"
    return answer


def place(group):
    """The folder of an alternative WebUI."""
    root = Path("/tmp/roots") / group["name"]
    shutil.rmtree(root, ignore_errors=True)
    for name, text in group.get("files", {}).items():
        file = root / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(text.encode("latin1"))
    for name, target in group.get("links", {}).items():
        (root / name).symlink_to(target)
    if "files" in group:
        (root / "translations").mkdir(parents=True)
        shutil.copy(HERE / "webui_xx.qm", root / "translations")
    return root


# These files are also in the test of the server.
DOWNLOADS = [("ten.txt", b"0123456789"), ("empty.bin", b""), ("\u00e9\u4e2d.mkv", b"m")]


def bencode(value):
    match value:
        case int():
            return b"i%de" % value
        case bytes():
            return b"%d:%s" % (len(value), value)
        case str():
            return bencode(value.encode())
        case list():
            return b"l" + b"".join(map(bencode, value)) + b"e"
        case dict():
            return b"d" + b"".join(bencode(key) + bencode(value[key]) for key in sorted(value)) + b"e"


def add_torrent():
    """Returns the ID of a complete torrent."""
    content = Path("/tmp/content/files")
    shutil.rmtree(content, ignore_errors=True)
    content.mkdir(parents=True)
    for name, data in DOWNLOADS:
        (content / name).write_bytes(data)
    data = b"".join(data for _, data in DOWNLOADS)
    info = {"name": "files", "piece length": 16384, "pieces": hashlib.sha1(data).digest(),
            "files": [{"length": len(data), "path": [name]} for name, data in DOWNLOADS]}
    torrent = bencode({"info": info})
    (HERE / "downloads.torrent").write_bytes(torrent)
    fields = {"savepath": b"/tmp/content", "stopped": b"false"}
    body = b"".join(b'--b\r\nContent-Disposition: form-data; name="%s"\r\n\r\n%s\r\n' % (name.encode(), value)
                    for name, value in fields.items())
    body += b'--b\r\nContent-Disposition: form-data; name="t"; filename="t"\r\n\r\n%s\r\n--b--\r\n' % torrent
    connection = http.client.HTTPConnection("127.0.0.1", PORT)
    connection.request("POST", "/api/v2/torrents/add", body, {"Content-Type": "multipart/form-data; boundary=b"})
    connection.getresponse().read()
    time.sleep(1)
    return hashlib.sha1(bencode(info)).hexdigest()


def run(group):
    places = {"{password}": PASSWORD, "{here}": str(HERE), "{root}": str(place(group))}
    settings = group["settings"]
    for name, value in places.items():
        settings = [line.replace(name, value) for line in settings]
    process = boot(group["name"], settings)
    cookies, results = [""], []
    try:
        torrent = add_torrent() if group["name"] == "downloads" else ""
        for request in group["requests"]:
            time.sleep(request.get("wait", 0))
            data = encode(request, cookies).replace(b"{torrent}", torrent.encode())
            with connect(group["name"] == "https") as connection:
                connection.sendall(data)
                received, closed = read_answers(connection)
            answers = parse(received, data.startswith(b"HEAD"))
            for answer in answers:
                for name, value in answer["headers"]:
                    if name == "set-cookie":
                        cookies.append(value.split(";")[0])
            is_static = b" /api/" not in data and not group["name"].startswith("custom-ui")
            results.append({"answers": [normalise(answer, is_static) for answer in answers], "closed": closed})
    finally:
        end(process)
    log = Path("/tmp/profiles") / group["name"] / "qBittorrent/data/logs/qbittorrent.log"
    lines = [re.sub(r"^\((.)\) \S+ - ", r"\1 ", line) for line in log.read_text().splitlines()]
    lines = [line.replace(str(PORT), "{port}").replace(places["{root}"], "{root}") for line in lines if "Web" in line]
    return {"name": group["name"], "results": results, "log": lines}


def main():
    groups = json.loads((HERE / "cases.json").read_text())
    if len(sys.argv) > 1:
        groups = [group for group in groups if group["name"] in sys.argv[1:]]
    recorded = [run(group) for group in groups]
    text = json.dumps(recorded, indent=1, ensure_ascii=False) + "\n"
    if len(sys.argv) > 1:
        print(text)
    else:
        (HERE / "recorded.json").write_text(text)


if __name__ == "__main__":
    main()
