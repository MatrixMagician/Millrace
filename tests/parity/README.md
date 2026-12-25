# Parity with upstream

`fixtures` holds what both programs start from, `scenarios` the steps, and `recorded` what upstream 5.3.1 answered.

## The Web API

Each file in `scenarios/api` shows one behaviour. `recorded/api` has the answers under the same name.

- `cargo xtask record-api [name...]` replays scenarios against upstream and writes the recordings. With `--check` it compares instead. It needs the container image of upstream and `containers/run cargo build -p mr-parity -p mr-swarm`.
- `cargo test -p millrace-nox --test webapi` replays them against Millrace and lists every difference with its JSON path.
- `known-differences.json` lists where Millrace differs on purpose or for now, and why. The test fails if an entry no longer applies.
- `cargo xtask coverage-api` lists the actions and parameters of checklist 7.1 that no scenario sends.

A scenario has these fields:

| Field | Meaning |
|---|---|
| `about` | What it shows. |
| `settings` | Entries of the settings file, for example `"WebUI/BanDuration": "2"`. |
| `named_settings` | Further settings files, for example `{"-rss": "old-rss/rules.conf"}` with a file below `fixtures`. |
| `login` | `false` if the client `main` should not log in before the first step. |
| `seeder` | Another peer, `{"torrent": "v1", "rate": 20000}` with bytes per second. |
| `steps` | The requests, in order. |

A step has these fields. Only `do` is required.

| Field | Meaning |
|---|---|
| `do` | `GET torrents/info` for an action, `GET /index.html` for another path, `raw 2` to send `body` as it is and read two answers, `sleep 500` in milliseconds, or `restart` to start the program again after it has ended. |
| `note` | What the step shows. |
| `query`, `form` | Parameters. A form value that is not a string is sent as JSON. |
| `files` | Uploads by file name. `{torrent:v1}` is a file in `fixtures/torrents`. |
| `body` | Another body. |
| `headers` | Further headers. `null` leaves one out that the client would send. |
| `client` | A name. Every client has its own cookies. The default is `main`. |
| `port` | Where the program listens, if that is not where it started. |
| `until` | Repeats the request until the values at these JSON pointers are as given. |
| `capture` | Keeps values for later steps as `{name}`. The place is a JSON pointer, `header:<name>` or `body`. |
| `pick` | Records only these fields of the objects in a list, for steps that show which objects an answer has. |
| `silent` | The answer is not recorded, only used by `until` and `capture`. |
| `in_transit` | A transfer runs, so amounts are volatile as well as rates. |

Texts may contain `{profile}`, `{fixtures}`, `{application}` (`qBittorrent` or `millrace`), `{web_port}`, `{bt_port}`, `{seeder}`, `{world}` (a server with trackers and torrents, see `crates/mr-parity/src/world.rs`), `{user}`, `{password}`, `{megabyte}` (that many letters), `{id:v1}` (the ID of a fixture) and `{file:<path>}` (a text below `fixtures`).

The tables in `crates/mr-parity/src/normal.rs` name everything that may differ between two runs. In a recording, `"<integer>"` and the like stand for a volatile value of that type, and `"standard headers": true` for the security headers that every answer has by default.
