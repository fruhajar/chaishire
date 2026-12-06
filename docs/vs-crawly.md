# Measured against signal-bot-crawly

`/work/signal-bot-crawly` is an earlier Signal bot of the same author's, running
in a private group since March 2026. Chaishire was built independently and
shares no code with it. This file records where the two designs disagree, so the
differences are choices rather than oversights.

| | crawly | chaishire |
|---|---|---|
| Backend | Open WebUI in front of Ollama, ComfyUI, SearXNG | `llama-server` directly |
| Signal transport | `signal-cli-rest-api`, polled every 10 s | `signal-cli` daemon, pushed over a unix socket |
| Crates | zero, everything hand-written | `serde`, `serde_json`, `toml` |
| Config | environment variables | TOML file plus `env` for the two systemd needs |
| Deployment | Dockerfile and compose | three systemd user units |
| Message state | in memory, lost on restart | JSONL per local day, 0600, retention enforced |
| Model choice | per group, switchable from chat | one, chosen by `deploy/sweep.py` measurement |

## Where chaishire is ahead

- **Push, not polling.** Up to ten seconds of latency removed, and no second
  service to run.
- **The log survives a restart.** crawly keeps messages in a `HashMap` and an
  archive capped near 10k entries, both lost on exit, and its own notes call the
  Signal API reads destructive. Chaishire appends every envelope to disk before
  any accept decision, which is also what made the null-`sourceNumber` bug
  visible: an empty log directory proved nothing was arriving.
- **Two parsing hazards cannot occur.** crawly scans the envelope as text, so it
  needed explicit cases for a mention carried inside a quoted message and for a
  phone number matching by prefix. Chaishire reads structured JSON and compares
  whole strings; both are now pinned by tests that exist because crawly's did.

## Gaps worth closing, in the order I would do them

1. **Chunked summarisation.** crawly packs a transcript into chunks that fit the
   context window and summarises in parts. Chaishire drops the oldest lines past
   `summary_chars`, so `/summarize 2d` silently summarises only the tail. This is
   the one real functional gap.
2. **DM access by shared group.** crawly's `DM_ACCESS=members` admits anyone who
   shares a group with the bot. Chaishire has only an explicit list or `["*"]`,
   and with phone number privacy the list has to hold UUIDs. Needs group
   membership, which means a `listGroups` call and a cache.
3. **Fact-check a quoted message.** crawly answers `is this true?` against the
   reply chain. In a group that is the natural gesture, and chaishire ignores the
   `quote` field entirely today, so a claim has to be retyped.
4. **Scheduled digests.** Daily, weekly or monthly in crawly. A systemd timer
   calling a one-shot would fit chaishire without an internal scheduler.
5. **Stay mode.** `stay` and `shut` suspend the mention requirement for a while,
   which matters more under `mention_only` than it did under a trigger word.
6. **Slow commands off the loop.** crawly runs image generation on a worker
   thread behind a busy flag. Chaishire blocks the loop for the whole generation,
   which on a 2B is 25 seconds of deafness.

## Divergences kept on purpose

- **The dependency rule.** crawly's own guidance is explicit: no external
  crates. Chaishire takes three. They buy a TOML config and real JSON handling;
  dropping them means hand-writing a TOML parser for no behavioural gain. Worth
  knowing that the rule was broken rather than discovering it later.
- **No image generation.** No ComfyUI here, and nothing on this laptop has the
  GPU budget for it.
- **One model, not per group.** The sweep picks it by measurement, and switching
  means restarting `llama-server`, so `deploy/setup.sh model` is a shell command
  rather than a chat command.
