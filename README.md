# OMNI

OMNI is a Signal bot that forks a group conversation. A member writes `@OMNI fork Bavaria trip`, and OMNI opens a new group for that topic, links it back to the group it came from, and posts its invite link. It drives a standard [signal-cli](https://github.com/AsamK/signal-cli) daemon over JSON-RPC.

## Commands

| Command | What it does |
|---|---|
| `@OMNI help` | Lists the commands. A bare mention and an unknown command get the same list. |
| `@OMNI fork [topic]` | Opens a new group named `(topic)` and as much of this group's name as fits in Signal's 32 characters, with this group's picture and a link back. With `OMNI_FORK_PICTURES` on, a picture sent with the command is used instead. The member who asked becomes its admin, and the invite link is posted here. |
| `@OMNI fork [topic] description [text]` | The same, with the text as the new group's description, above the link back. `popisek` works in place of `description`. Put a topic that itself contains one of these words in quotes: `@OMNI fork "Job description ideas"`. |
| `@OMNI list` | Lists the open forks of this group with their invite links. |

A fork cannot be forked again unless `OMNI_ALLOW_NESTED_FORKS` is on. Once an hour OMNI leaves every fork it is the last member of.

## Run

OMNI needs a signal-cli daemon with a registered account, listening on a Unix socket. The image carries both programs:

```sh
docker build --provenance=false --sbom=false -t omni .
```

Run the image twice with a shared volume. One container runs `signal-cli --config <dir> -a <account> daemon --socket <path> --receive-mode on-connection --ignore-attachments --ignore-stories`, the other runs `omni` with `OMNI_SOCKET` set to the same path. With `OMNI_FORK_PICTURES` on, leave out `--ignore-attachments`, so signal-cli keeps the pictures OMNI reads. signal-cli then keeps every attachment sent to any of OMNI's groups, and OMNI only needs one for the moment it answers a fork, so delete the old ones regularly, for example every 10 minutes: `find <dir>/attachments -type f -mmin +60 -delete`. `scripts/omni.sh run` does this by itself.

On a Mac with signal-cli, jq and Rust installed, `scripts/omni.sh register` takes the account over from its Account Key and Recovery Key, and `scripts/omni.sh run` starts both programs. Recovery makes signal-cli the account's primary device, so use a dedicated account.

## Settings

| Variable | Default | Meaning |
|---|---|---|
| `OMNI_ACCOUNT` | required | The account's ACI as a UUID, which Signal Android shows as the Account Key. OMNI answers only mentions of this account. |
| `OMNI_FORKS` | required | The JSON file where OMNI records the forks it made. It is created on the first fork. |
| `OMNI_SOCKET` | `$XDG_RUNTIME_DIR/signal-cli/socket`, or the same path under the temporary directory | The signal-cli daemon's socket. |
| `OMNI_ALLOW_NESTED_FORKS` | off | `1` lets members fork a fork. |
| `OMNI_CLOSE_IDLE_FORKS` | off | `1` closes a fork after 7 days without a message: OMNI says so, removes every member, turns the link off and leaves. |
| `OMNI_FORK_PICTURES` | off | `1` gives a fork the picture sent with `@OMNI fork` instead of this group's picture. The sent picture must state its size and be at most 10 MiB. signal-cli must then run without `--ignore-attachments` and its attachments older than an hour should be deleted, see Run. |

Any other value of a switch stops OMNI at start.

## Develop

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The tests run OMNI against a scripted signal-cli on a Unix socket pair, with no network and no Signal account. CI runs the same three commands on every push.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in OMNI by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

The image also carries signal-cli, licensed under GPL-3.0, and its libsignal, licensed under AGPL-3.0. OMNI talks to signal-cli over a socket and links neither.
