"""Writes countries.mmdb, a small database in the format of MaxMind: python3 countries.py

127.0.0.0/8 and 2001:db8::/32 are in Germany and France, 10.0.0.0/8 has an entry without a country."""

import ipaddress
import pathlib

SEPARATOR = bytes(16)
STRING, MAP, UINT16, UINT32, UINT64, ARRAY = 2, 7, 5, 6, 9, 11
NETWORKS = {"::ffff:127.0.0.0/104": "DE", "2001:db8::/32": "FR", "::ffff:10.0.0.0/104": None}


def control(kind, size):
    assert size < 29
    return bytes([kind << 5 | size]) if kind < 8 else bytes([size, kind - 7])


def encode(value):
    if isinstance(value, str):
        return control(STRING, len(value)) + value.encode()
    if isinstance(value, dict):
        return control(MAP, len(value)) + b"".join(encode(key) + encode(item) for key, item in value.items())
    if isinstance(value, list):
        return control(ARRAY, len(value)) + b"".join(map(encode, value))
    if isinstance(value, bytes):
        return value
    kind, number, size = value
    return control(kind, size) + number.to_bytes(size, "big")


def pointer(offset):
    return bytes([1 << 5 | offset >> 8, offset & 0xFF])


# The first entry holds the name of the key that the others point to.
data = encode({"country": {"iso_code": "DE"}})
key = pointer(data.index(encode("iso_code")))
offsets = {"DE": 0, "FR": len(data)}
data += encode({"country": b"\xe1" + key + encode("FR")})
offsets[None] = len(data)
data += encode({"continent": {"code": "EU"}})

nodes = [[None, None]]
for network, country in NETWORKS.items():
    network = ipaddress.ip_network(network)
    bits = f"{int(network.network_address):0128b}"[: network.prefixlen]
    node = 0
    for bit in map(int, bits[:-1]):
        if nodes[node][bit] is None:
            nodes.append([None, None])
            nodes[node][bit] = len(nodes) - 1
        node = nodes[node][bit]
    nodes[node][int(bits[-1])] = ("data", offsets[country])


def record(target):
    if target is None:
        return len(nodes)
    return target if isinstance(target, int) else len(nodes) + len(SEPARATOR) + target[1]


tree = b"".join(record(target).to_bytes(3, "big") for node in nodes for target in node)
metadata = {
    "binary_format_major_version": (UINT16, 2, 1),
    "binary_format_minor_version": (UINT16, 0, 0),
    "build_epoch": (UINT64, 1_764_590_400, 4),  # 2025-12-01 12:00:00 UTC
    "database_type": "DBIP-Country-Lite",
    "description": {"en": "Test"},
    "ip_version": (UINT16, 6, 1),
    "languages": ["en"],
    "node_count": (UINT32, len(nodes), 2),
    "record_size": (UINT16, 24, 1),
}
path = pathlib.Path(__file__).with_name("countries.mmdb")
path.write_bytes(tree + SEPARATOR + data + b"\xab\xcd\xefMaxMind.com" + encode(metadata))
