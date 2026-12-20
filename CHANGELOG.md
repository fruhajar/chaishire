# Changelog

Newest first. Versions before 0.30.0 shipped before this file existed; their
history is the git log and its tags.

Still 0.x because the configuration and the on-disk formats are provisional:
the sealed log, the analysis database and the persona vault have all changed
shape inside the last month, and nobody should build on them yet.

## [0.30.0] 2026-12-20

Conversation memory ported from signal-bot-crawly by hajekad (PR #1), with
fixes made before merging.

### Added

- Thread memory rebuilt from the sealed log: quote ancestry, keywords, a reply
  graph, recency and, optionally, a local multilingual sentence encoder
  (`deploy/setup.sh memory` installs and checksums it). Older exchanges are
  consolidated into notes while idle.
- Replies wait while anyone in the thread is typing, and ten seconds after. A
  follow-up on the same branch can revise an unsent draft. Repetitive drafts
  get one private review pass.
- Photos and videos as private observations, with ffmpeg sampling up to six
  frames of a clip into one silent JPEG.
- Exact prompt-prefix reuse on one dedicated llama-server slot, with the
  character re-warmed when the bot switches threads.
- `vision.describe_unasked`, off by default: whether pictures nobody showed the
  bot are described at all.

### Changed

- `llama-server.service` now runs with `--cache-reuse 0` and the slot, web UI
  and request logging switched off. Rerun `deploy/setup.sh install` to pick it
  up.
- Under load the queue still accepts and logs every message, but once eight are
  waiting, ordinary chat is not answered late. Commands always are. A hard
  limit of 1024 queued messages is the only place a message is dropped.
- Config errors name the problem and the line without quoting the line, which
  may hold the account number.

### Fixed, before merging

- One day file with records under an old key made expiry fail, and with it
  every reply. Scrubs now carry unreadable records through untouched.
- A remote delete matching no message by its sender wiped the room's prepared
  replies; it now changes nothing, and a real one drops only the replies that
  could depend on it. A store error no longer skips the in-memory purge.
- `/forget undo`, the bare `/forget` and commands in groups the bot ignores no
  longer hold up or drop other rooms' replies.
- A refused historical quote lost the answer; it is now sent plainly.
- MP4s with their index after the media, as phones write them, got no preview;
  they now fall back to a private file. ffmpeg outside `/usr/bin` is found.
- `persona.across_groups = true`, which the PR made refuse to start, works again.
- `setup.sh` reused an array's name for a string, which failed shellcheck.

### Dependencies

`ndarray`, `safetensors`, `sha2` and `tokenizers` (with `fancy-regex`) for the
sentence encoder: 89 crates on top of the previous 37, including `rayon`,
`rand` and wasm-bindgen as transitive dependencies. They are compiled in even
when the encoder's model files are not installed. Making the encoder an
optional Cargo feature is an open question.

### Still cannot

- `/summarize` covers what people said, not the bot's own replies. Deliberate
  in the port, and tested as such.
- The owner's own-device messages in a DM are not logged, and `/summarize` from
  that device is refused.
- Live Signal and a deployed llama.cpp have not been tried with this version.
