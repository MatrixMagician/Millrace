#!/usr/bin/env python3
"""Compares millrace-nox with qbittorrent-nox on one profile of 10,000 torrents, as section 9 of the spec asks.

usage: webapi.py <millrace-nox> [torrents] [rounds] [changes in a round]. Runs inside the image of upstream-nox.Containerfile.
"""
import hashlib, http.client, json, os, shutil, statistics, subprocess, sys, time, urllib.parse
from pathlib import Path

MILLRACE = sys.argv[1]
COUNT = int(sys.argv[2]) if len(sys.argv) > 2 else 10_000
ROUNDS = int(sys.argv[3]) if len(sys.argv) > 3 else 3
CHANGES = int(sys.argv[4]) if len(sys.argv) > 4 else 8
PORT = 18080
ROOT = Path("/tmp/perf")


def bencode(value):
    if isinstance(value, int):
        return b"i%de" % value
    if isinstance(value, str):
        value = value.encode()
    if isinstance(value, bytes):
        return b"%d:%s" % (len(value), value)
    if isinstance(value, list):
        return b"l" + b"".join(map(bencode, value)) + b"e"
    return b"d" + b"".join(bencode(key) + bencode(value[key]) for key in sorted(value)) + b"e"


def torrent(number):
    pieces = b"".join(hashlib.sha1(b"%d %d" % (number, piece)).digest() for piece in range(40))
    info = {"name": f"Some.Torrent.With.A.Usual.Name.{number:05}", "piece length": 1 << 20, "pieces": pieces,
            "files": [{"length": 10 << 20, "path": [f"file {index}.bin"]} for index in range(4)]}
    return bencode({"announce": f"http://tracker{number % 20}.invalid/announce", "info": info})


class Api:
    def __init__(self):
        self.connection = http.client.HTTPConnection("127.0.0.1", PORT, timeout=120)
        self.cookie = None

    def call(self, path, body=None, headers=None):
        # Without its session, every call for changes would get the full answer.
        headers = dict(headers or {}, **({"Cookie": self.cookie} if self.cookie else {}))
        self.connection.request("POST" if body is not None else "GET", "/api/v2/" + path, body, headers)
        answer = self.connection.getresponse()
        if answer.getheader("Set-Cookie"):
            self.cookie = answer.getheader("Set-Cookie").split(";")[0]
        data = answer.read()
        if answer.status != 200:
            raise RuntimeError(f"{path}: {answer.status} {data[:200]}")
        return data

    def form(self, path, **fields):
        return self.call(path, urllib.parse.urlencode(fields), {"Content-Type": "application/x-www-form-urlencoded"})

    def add(self, numbers):
        mark = "----------boundary"
        parts = [f'--{mark}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode()
                 for name, value in (("stopped", "true"), ("savepath", "/tmp/downloads"))]
        for number in numbers:
            head = f'--{mark}\r\nContent-Disposition: form-data; name="torrents"; filename="{number}.torrent"\r\n'
            parts.append(head.encode() + b"Content-Type: application/x-bittorrent\r\n\r\n" + torrent(number) + b"\r\n")
        body = b"".join(parts) + f"--{mark}--\r\n".encode()
        return self.call("torrents/add", body, {"Content-Type": f"multipart/form-data; boundary={mark}"})


def start(command):
    begin = time.monotonic()
    log = open(ROOT / "log", "wb")
    program = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
    ready = None
    while True:
        try:
            api = Api()
            if ready is None:
                api.call("app/version")
                ready = time.monotonic() - begin
            return program, api, begin, ready
        except (OSError, http.client.HTTPException, RuntimeError):
            if program.poll() is not None or time.monotonic() - begin > 180:
                sys.exit(f"{command[0]} does not answer:\n{(ROOT / 'log').read_text(errors='replace')[-2000:]}")
            time.sleep(0.005)


def wait_for(api, count):
    while int(api.call("torrents/count")) < count:
        time.sleep(0.01)


def stop(program):
    program.terminate()
    program.wait(120)


def memory(program):
    status = Path(f"/proc/{program.pid}/status").read_text()
    return next(int(line.split()[1]) / 1024 for line in status.splitlines() if line.startswith("VmRSS"))


def timed(call):
    begin = time.perf_counter()
    data = call()
    return (time.perf_counter() - begin) * 1000, data


def measure(command):
    program, api, begin, ready = start(command)
    wait_for(api, COUNT)
    loaded = time.monotonic() - begin
    time.sleep(15)
    idle = memory(program)
    # A server may close a connection that was idle for so long.
    api = Api()
    api.call("app/version")
    full = []
    for _ in range(20):
        took, data = timed(lambda: api.call("sync/maindata?rid=0"))
        full.append(took)
    answer = json.loads(data)
    assert len(answer["torrents"]) == COUNT, len(answer["torrents"])
    hashes = sorted(answer["torrents"])
    # Both programs refresh their view every 1.5 seconds, so the change has to arrive before the timed call.
    partial, sizes, rid = [], [], answer["rid"]
    changed = "|".join(hashes[:: 100])
    for number in range(CHANGES):
        api.form("torrents/setDownloadLimit", hashes=changed, limit=(number + 1) * 1024 * 100)
        time.sleep(2)
        took, data = timed(lambda: api.call(f"sync/maindata?rid={rid}"))
        answer = json.loads(data)
        rid = answer["rid"]
        partial.append(took)
        sizes.append(len(answer.get("torrents", {})))
        assert not answer.get("full_update") and sizes[-1] < COUNT, "this is not an incremental answer"
    stop(program)
    return {"ready s": ready, "loaded s": loaded, "idle MiB": idle, "full ms": statistics.median(full),
            "1% ms": statistics.median(partial), "torrents in 1%": statistics.median(sizes)}


def main():
    shutil.rmtree(ROOT, ignore_errors=True)
    config = ROOT / "upstream/qBittorrent/config"
    config.mkdir(parents=True)
    (config / "qBittorrent.conf").write_text(
        "[LegalNotice]\nAccepted=true\n\n[Preferences]\nWebUI\\LocalHostAuth=false\n"
        f"WebUI\\Port={PORT}\n\n[BitTorrent]\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\n"
        "Session\\QueueingSystemEnabled=false\n\n[Network]\nPortForwardingEnabled=false\n")
    upstream = ["qbittorrent-nox", f"--profile={ROOT}/upstream"]
    program, api, *_ = start(upstream)
    for first in range(0, COUNT, 200):
        api.add(range(first, min(first + 200, COUNT)))
    wait_for(api, COUNT)
    time.sleep(5)
    stop(program)
    print("profile made", flush=True)
    result = subprocess.run([MILLRACE, f"--profile={ROOT}/millrace", f"--import-profile={ROOT}/upstream"],
                            capture_output=True, text=True, stdin=subprocess.DEVNULL)
    print("import", result.returncode, (result.stdout + result.stderr).strip()[-300:], flush=True)
    millrace = [MILLRACE, f"--profile={ROOT}/millrace"]
    results = {"upstream": [], "millrace": []}
    for number in range(ROUNDS):
        for name, command in (("upstream", upstream), ("millrace", millrace)):
            results[name].append(measure(command))
            print(number, name, {key: round(value, 2) for key, value in results[name][-1].items()}, flush=True)
    print(f"{'metric':<16}{'upstream':>10}{'millrace':>10}{'ratio':>8}")
    for key in results["upstream"][0]:
        ours, theirs = (statistics.median(run[key] for run in results[name]) for name in ("millrace", "upstream"))
        print(f"{key:<16}{theirs:>10.2f}{ours:>10.2f}{ours / theirs if theirs else 0:>8.2f}")


if __name__ == "__main__":
    main()
