# An expansion of signal-bot-crawly

This comparison describes the original signal-bot-crawly deployment and
Chaishire 0.32.0, not a feature inventory of current Crawly. The two projects
have since exchanged ideas and code. Chaishire's thread memory, for example,
was ported from Crawly in 0.30.0.

| | crawly | chaishire |
|---|---|---|
| Backend | Open WebUI in front of Ollama, ComfyUI, SearXNG | `llama-server` directly |
| Signal transport | `signal-cli-rest-api`, polled every 10 s | `signal-cli` daemon, pushed over a unix socket |
| Crates | zero, everything hand-written | a few direct ones, for JSON, TOML, encryption and the sentence encoder |
| Config | environment variables | TOML file plus `env` for the two systemd needs |
| Deployment | Dockerfile and compose | systemd user units, with a separate optional vision server |
| Message state | in memory, lost on restart | one encrypted file per local day, 0600, retention enforced |
| Model choice | per group, switchable from chat | one chat model across groups, set by the operator |

## Where chaishire is ahead

- **Push, not polling.** Up to ten seconds of latency removed, and no second
  service to run.
- **The log survives a restart.** With the default settings, Chaishire keeps
  eligible group messages for 14 days, even if it did not reply. It can rebuild
  a thread's retrieval graph from its own sealed records. The group allowlist
  controls replies, not the scope of the log.
- **Two parsing hazards cannot occur.** crawly scans the envelope as text, so it
  needed explicit cases for a mention carried inside a quoted message and for a
  phone number matching by prefix. Chaishire reads structured JSON and compares
  whole strings; both are now pinned by tests that exist because crawly's did.

## Two jobs, not one lagging behind the other

Crawly was designed as a full assistant, with tools and image generation.
Chaishire answers in Signal. Search is explicit, not a tool the model can
invoke. Pictures and video previews use a separate vision server. A reader
keeps receiving messages while a single worker serializes inference on the
same CPU cores. Other replies can still queue behind a slow call.

Chaishire now supports chunked summaries, `/stay`, `/shut`, and retrieval
along explicit reply paths. `/fact-check` still needs the claim as text;
it does not forward the quoted parent to search. DM access still requires
an explicit number or UUID. The wildcard belongs to `allow_groups` only.
See the [remaining decisions](iterations.md#7-the-carried-over-four).

## What goes the other way

The traffic is not one directional. Crawly took the signal-cli daemon transport,
`DM_ALLOW`, asking signal-cli for `BOT_UUID`, and manual receive mode from this
project's findings. Two bugs found here are worth knowing in any Signal bot:
`get("sourceNumber")` returns `Some(Value::Null)` rather than `None` when phone
number privacy is on, which silently drops every message, and a mention carried
inside a quoted message is not an address.

What chaishire can produce that crawly cannot is the data at the bottom end.
`deploy/sweep.py` measures speed, instruction following, factual recall,
calibration and verbosity across small models on one machine. The shim in `deploy/crawly-shim.py` serves just enough of Open
WebUI's API for crawly to run against a bare `llama-server`, so the two can be
compared on one model and one machine when that question comes up again.

## Divergences kept on purpose

- **Dependencies.** Chaishire uses maintained libraries for serialization,
  config editing, encryption and the optional sentence encoder. Its HTTP and
  Signal transports are synchronous.
- **No image generation.** No ComfyUI here, and nothing on this laptop has the
  GPU budget for it.
- **One model, not per group.** The operator picks it, and switching
  means restarting `llama-server`, so `deploy/setup.sh model` is a shell command
  rather than a chat command.
