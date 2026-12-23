#!/usr/bin/env python3
"""Keeps what upstream serves as the WebUI: the type of every file, and a hash of all of them per locale.

Runs like record.py. With a directory as its argument it also leaves the files there.
"""
import hashlib
import http.client
import json
import re
import sys
import xml.etree.ElementTree as xml
from pathlib import Path

from record import HERE, PORT, boot, end

WWW = HERE.parents[3] / "vendor/upstream/src/webui/www"
OTHERS = ["C", "de_DE", "en_US", "pt", "nb_NO", "sr_RS@latin", "zh"]


def fetch(files, locale):
    process = boot("files", ["LocalHostAuth=false", "SessionsCountLimit=0", "[Preferences]", f"General\\Locale={locale}"])
    try:
        connection = http.client.HTTPConnection("127.0.0.1", PORT)
        for file in files:
            connection.request("GET", "/" + file.removeprefix("private/").removeprefix("public/"))
            response = connection.getresponse()
            yield file, response.getheader("content-type"), response.getheader("cache-control"), response.read()
    finally:
        end(process)


def main():
    files = [file.text for file in xml.parse(WWW / "webui.qrc").iter("file")]
    private = {file.removeprefix("private/") for file in files if file.startswith("private/")}
    # A session hides these.
    files = sorted(file for file in files if file.startswith("private/") or file.removeprefix("public/") not in private)
    locales = [file.text[6:-3] for file in xml.parse(WWW / "translations/webui_translations.qrc").iter("file")]
    types, hashes = {}, {}
    for locale in locales + OTHERS:
        digest, cache_id = hashlib.sha256(), None
        for file, content_type, caching, body in fetch(files, locale):
            types[file] = [content_type, caching]
            if file == "private/addpeers.html":
                cache_id = re.search(rb"\?.*?=(\w+)", body)[1]
            if content_type.startswith("text/"):
                body = body.replace(cache_id, b"${CACHEID}")
            digest.update(file.encode() + b"\0" + body)
            if len(sys.argv) > 1:
                target = Path(sys.argv[1]) / locale / file
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(body)
        hashes[locale] = digest.hexdigest()
    recorded = {"types": types, "hashes": hashes}
    (HERE / "recorded_files.json").write_text(json.dumps(recorded, indent=1, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
