"""Lets a running Sonarr test, save and use the server as its download client.

usage: sonarr.py <server address> <server port> <container runtime> <Sonarr's container>
"""

import json
import subprocess
import sys
import time
import urllib.error
import urllib.request

SONARR = "http://127.0.0.1:18989"
PATIENCE = 90


def api_key(runtime, name):
    """Sonarr writes its settings on the first start."""
    deadline = time.monotonic() + PATIENCE
    while time.monotonic() < deadline:
        result = subprocess.run([runtime, "exec", name, "cat", "/config/config.xml"], capture_output=True, text=True)
        if "<ApiKey>" in result.stdout:
            return result.stdout.split("<ApiKey>")[1].split("<")[0]
        time.sleep(1)
    raise SystemExit("Sonarr did not write its settings")


def call(key, method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    headers = {"X-Api-Key": key, "Content-Type": "application/json"}
    request = urllib.request.Request(SONARR + "/api/v3/" + path, data, headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            return response.status, json.loads(response.read() or b"null")
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode()


def wait_until_ready(key):
    deadline = time.monotonic() + PATIENCE
    while time.monotonic() < deadline:
        try:
            if call(key, "GET", "system/status")[0] == 200:
                return
        except OSError:
            pass
        time.sleep(1)
    raise SystemExit("Sonarr did not answer")


def main():
    host, port, runtime, name = sys.argv[1:]
    key = api_key(runtime, name)
    wait_until_ready(key)
    version = call(key, "GET", "system/status")[1]["version"]

    clients = call(key, "GET", "downloadclient/schema")[1]
    client = next(client for client in clients if client["implementation"] == "QBittorrent")
    values = {"host": host, "port": int(port), "username": "admin", "password": "adminadmin", "tvCategory": "tv-sonarr"}
    for field in client["fields"]:
        if field["name"] in values:
            field["value"] = values[field["name"]]
    client.update(name="server", enable=True)

    wrong = json.loads(json.dumps(client))
    next(field for field in wrong["fields"] if field["name"] == "password")["value"] = "wrong"
    status, answer = call(key, "POST", "downloadclient/test", wrong)
    # Sonarr says the same about a wrong password on qBittorrent 5.3.1.
    assert status == 400 and "Unable to connect" in answer, f"a wrong password gave {status}: {answer}"

    status, answer = call(key, "POST", "downloadclient/test", client)
    assert status == 200, f"the connection test gave {status}: {answer}"
    status, answer = call(key, "POST", "downloadclient", client)
    assert status == 201, f"saving the client gave {status}: {answer}"
    # Sonarr polls the client from now on and reports what it cannot read.
    status, _ = call(key, "POST", "command", {"name": "RefreshMonitoredDownloads"})
    assert status == 201, f"the refresh gave {status}"
    time.sleep(5)
    status, health = call(key, "GET", "health")
    problems = [item for item in health if "DownloadClient" in item["source"]]
    assert status == 200 and not problems, f"Sonarr reports {problems}"
    print(f"Sonarr {version} connects, creates its category and reads the torrents")


main()
