# An expansion of signal-bot-crawly

Signal Bot Crawly has run in a private group since March 2026: zero-dependency
Rust in front of Open WebUI, deployed with Docker, polling a signal-cli REST
gateway. Chaishire is the same idea moved onto one quiet laptop, with
`llama-server` reached directly and systemd in place of containers.

**Expansion of the intent, not a fork of the code.** Comparing same-named modules
line by line: `config.rs`, `main.rs` and `store.rs` share nothing at all,
`http.rs` shares four lines (`use std::net::TcpStream;` and two error-mapping
idioms), and `signal.rs` shares exactly one, `pub sender_name: Option<String>,`
which both arrived at separately. Chaishire also has seven modules crawly has
none of, and crawly six that chaishire does not need.

So the useful comparison is not textual. What follows is where the two designs
disagree, so the differences are choices rather than oversights, and what crawly
already does that this has not reached yet.

| | crawly | chaishire |
|---|---|---|
| Backend | Open WebUI in front of Ollama, ComfyUI, SearXNG | `llama-server` directly |
| Signal transport | `signal-cli-rest-api`, polled every 10 s | `signal-cli` daemon, pushed over a unix socket |
| Crates | zero, everything hand-written | a few direct ones, for JSON, TOML, encryption and the sentence encoder |
| Config | environment variables | TOML file plus `env` for the two systemd needs |
| Deployment | Dockerfile and compose | three systemd user units |
| Message state | in memory, lost on restart | one encrypted file per local day, 0600, retention enforced |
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

## Two jobs, not one lagging behind the other

Crawly is the full assistant: a 20B behind Open WebUI, with an agent loop, tools,
MCP servers, image generation and vision. It assumes hardware that can afford all
of that. Chaishire is the helper: one small model on four cores in a quiet
laptop, answering when named and going quiet again, where the whole design
problem is what still works at 11 seconds a reply and 4/6 on obedience probes.

That makes most of crawly's feature list a deliberate decline rather than a
backlog:

- **No agent loop or tools.** Every turn that considers tools costs prefill, and
  prefill here is 107 tok/s. A 2B is also a poor tool caller, so the loop would
  spend the budget deciding badly.
- **No image generation.** Nothing on this machine has the GPU for it. Vision,
  on the other hand, turned out to be affordable on a second `llama-server`, at
  tens of seconds a picture.
- **No MCP.** Same reason as tools, plus it is a capability surface, and the
  injection note above explains why this bot has deliberately few.
- **No per-group models.** One `llama-server`, one model, chosen by measurement.

What is still worth taking is the handful of things that serve a helper rather
than an assistant.

1. ~~**Chunked summarisation.**~~ Done in 0.4.0, following crawly's shape: pack
   lines into chunks that fit the context, summarise each, then summarise the
   summaries. `store.max_chunks` caps the model calls, which matters more here
   than there: four parts on a 2B is a minute of waiting, so the cap is a hard
   limit and the reply states when it bit.
2. **DM access by shared group.** crawly's `DM_ACCESS=members` admits anyone who
   shares a group with the bot. Chaishire has only an explicit list or `["*"]`,
   and with phone number privacy the list has to hold UUIDs. Needs group
   membership, which means a `listGroups` call and a cache.
3. **Fact-check a quoted message.** crawly answers `is this true?` against the
   reply chain. In a group that is the natural gesture, and chaishire ignores the
   `quote` field entirely today, so a claim has to be retyped.
4. **Stay mode.** `stay` and `shut` suspend the mention requirement for a while,
   which matters more under `mention_only` than it did under a trigger word.
5. **Slow commands off the loop.** crawly runs image generation on a worker
   thread behind a busy flag. Chaishire blocks the loop for the whole generation,
   which on a 2B is 25 seconds of deafness, and a helper that goes deaf for 25
   seconds is a worse helper than a slow one.

Scheduled digests are a maybe: a systemd timer calling a one-shot would fit
without an internal scheduler, but a helper that speaks unprompted is a
different thing from one that answers when named.

## What goes the other way

The traffic is not one directional. Crawly took the signal-cli daemon transport,
`DM_ALLOW`, asking signal-cli for `BOT_UUID`, and manual receive mode from this
project's findings. Two bugs found here are worth knowing in any Signal bot:
`get("sourceNumber")` returns `Some(Value::Null)` rather than `None` when phone
number privacy is on, which silently drops every message, and a mention carried
inside a quoted message is not an address.

What chaishire can produce that crawly cannot is the data at the bottom end.
`deploy/sweep.py` measures speed, instruction following, factual recall,
calibration and verbosity across models from 350M to 4B on one machine, and the
README table is the result. A bot that assumes a 20B never has to find out where
the floor is. The shim in `deploy/crawly-shim.py` serves just enough of Open
WebUI's API for crawly to run against a bare `llama-server`, so the two can be
compared on one model and one machine when that question comes up again.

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
