#!/usr/bin/env python3
"""Compares how fast millrace-nox and qbittorrent-nox download over the loopback interface, as section 9 of the spec asks.

usage: throughput.py <millrace-nox> [MiB] [rounds]. Runs inside the image of upstream-nox.Containerfile.
The seed is always upstream, so only the downloader differs. Mount a tmpfs on /tmp, because the speed of a disk varies
more than the programs do.
"""
import hashlib, http.client, json, os, shutil, statistics, subprocess, sys, time, urllib.parse
from pathlib import Path

MILLRACE = sys.argv[1]
SIZE = (int(sys.argv[2]) if len(sys.argv) > 2 else 2048) << 20
ROUNDS = int(sys.argv[3]) if len(sys.argv) > 3 else 6
PIECE = 4 << 20
ROOT = Path("/tmp/throughput")
SEED_API, SEED_PEER, API, PEER = 18080, 26881, 18081, 26882


def bencode(value):
    if isinstance(value, int):
        return b"i%de" % value
    if isinstance(value, str):
        value = value.encode()
    if isinstance(value, bytes):
        return b"%d:%s" % (len(value), value)
    return b"d" + b"".join(bencode(key) + bencode(value[key]) for key in sorted(value)) + b"e"


def call(port, path, body=None, headers=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
    connection.request("POST" if body is not None else "GET", "/api/v2/" + path, body, headers or {})
    answer = connection.getresponse()
    data = answer.read()
    connection.close()
    if answer.status != 200:
        raise RuntimeError(f"{path}: {answer.status} {data[:200]}")
    return data


def form(port, path, **fields):
    return call(port, path, urllib.parse.urlencode(fields), {"Content-Type": "application/x-www-form-urlencoded"})


def add(port, torrent, **fields):
    mark = "----------boundary"
    parts = [f'--{mark}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n' for name, value in fields.items()]
    head = "".join(parts) + f'--{mark}\r\nContent-Disposition: form-data; name="torrents"; filename="a.torrent"\r\n'
    body = head.encode() + b"Content-Type: application/x-bittorrent\r\n\r\n" + torrent + f"\r\n--{mark}--\r\n".encode()
    call(port, "torrents/add", body, {"Content-Type": f"multipart/form-data; boundary={mark}"})


def start(program, name, config_path, api, peer):
    shutil.rmtree(ROOT / name, ignore_errors=True)
    config = ROOT / name / config_path
    config.parent.mkdir(parents=True)
    config.write_text(
        "[LegalNotice]\nAccepted=true\n\n[Preferences]\nWebUI\\LocalHostAuth=false\n"
        f"WebUI\\Port={api}\n\n[BitTorrent]\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\n"
        f"Session\\PeXEnabled=false\nSession\\Port={peer}\nSession\\BTProtocol=TCP\nSession\\QueueingSystemEnabled=false\n\n"
        "[Network]\nPortForwardingEnabled=false\n")
    log = open(ROOT / f"{name}.log", "wb")
    running = subprocess.Popen([program, f"--profile={ROOT / name}"], stdin=subprocess.DEVNULL, stdout=log, stderr=log)
    for _ in range(2000):
        try:
            call(api, "app/version")
            return running
        except (OSError, http.client.HTTPException, RuntimeError):
            time.sleep(0.01)
    sys.exit((ROOT / f"{name}.log").read_text(errors="replace")[-2000:])


def cpu_seconds(program):
    fields = Path(f"/proc/{program.pid}/stat").read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def download(program, name, config_path, torrent, infohash):
    running = start(program, name, config_path, API, PEER)
    target = ROOT / "target"
    shutil.rmtree(target, ignore_errors=True)
    target.mkdir()
    add(API, torrent, savepath=str(target), stopped="false")
    while not json.loads(call(API, f"torrents/info?hashes={infohash}")):
        time.sleep(0.01)
    begin = time.monotonic()
    form(API, "torrents/addPeers", hashes=infohash, peers=f"127.0.0.1:{SEED_PEER}")
    # Asking for the pieces is cheap, and shows each one as soon as it is finished.
    first = None
    while True:
        states = json.loads(call(API, f"torrents/pieceStates?hash={infohash}"))
        done = states.count(2)
        now = time.monotonic()
        # The connection takes a moment, which is not throughput.
        if first is None and done:
            first = (now, done)
        if done == len(states):
            break
        if now - begin > 180:
            sys.exit(f"{name} got only {done} of {len(states)} pieces\n" + (ROOT / f"{name}.log").read_text()[-1000:])
        time.sleep(0.02)
    rate = (len(states) - first[1]) * PIECE / (now - first[0]) / (1 << 20)
    used = cpu_seconds(running)
    running.terminate()
    running.wait(60)
    return rate, used


def main():
    shutil.rmtree(ROOT, ignore_errors=True)
    (ROOT / "source").mkdir(parents=True)
    pieces = []
    with open(ROOT / "source/data.bin", "wb") as file:
        for _ in range(SIZE // PIECE):
            block = os.urandom(PIECE)
            pieces.append(hashlib.sha1(block).digest())
            file.write(block)
    info = {"name": "data.bin", "piece length": PIECE, "pieces": b"".join(pieces), "length": SIZE}
    torrent, infohash = bencode({"info": info}), hashlib.sha1(bencode(info)).hexdigest()
    seed = start("qbittorrent-nox", "seed", "qBittorrent/config/qBittorrent.conf", SEED_API, SEED_PEER)
    add(SEED_API, torrent, savepath=str(ROOT / "source"), stopped="false", skip_checking="true")
    time.sleep(3)
    print("seed", json.loads(call(SEED_API, "torrents/info"))[0]["state"], flush=True)
    programs = {"upstream": ("qbittorrent-nox", "qBittorrent/config/qBittorrent.conf"),
                "millrace": (MILLRACE, "millrace/config/millrace.conf")}
    rates = {name: [] for name in programs}
    for number in range(ROUNDS):
        # Each program is as often first as second.
        for name in sorted(programs, reverse=number % 2 == 0):
            rate, used = download(programs[name][0], name, programs[name][1], torrent, infohash)
            rates[name].append(rate)
            print(number, name, f"{rate:.0f} MiB/s, {used:.1f} s of CPU", flush=True)
    seed.terminate()
    seed.wait(60)
    for name, values in rates.items():
        print(f"{name}: median {statistics.median(values):.0f} MiB/s, from {min(values):.0f} to {max(values):.0f}")
    print(f"ratio {statistics.median(rates['millrace']) / statistics.median(rates['upstream']):.2f}")


main()
