# Roadmap

Written 2026-12-11 at 0.9.0, revised 2026-12-12 at 0.13.0. Ordered by what unblocks what, not by what is most
interesting. Three large tracks were added on the day this was written and they
sit at the end on purpose: each one depends on something smaller being finished
first.

## What the roadmap is not allowed to break

Everything below is judged against these. A change that wins on capability and
loses one of these is the wrong change.

- **A helper, not an assistant.** Chaishire answers when named and stays quiet
  otherwise. Crawly is the assistant; see `from-crawly.md`.
- **Inference stays local.** Four cores and no GPU is the constraint the voice,
  the length limits and the prompts are all tuned around.
- **One-to-one messages do not reach the disk.** `LogScope::Groups` is the
  default because a group transcript is already shared with that group and a DM
  is not.
- **Nothing identifying leaves in telemetry.** Static label values are the
  mechanism, not a convention.
- **Few dependencies.** serde, serde_json, toml, and since 0.12.0
  chacha20poly1305 plus zeroize, whose argument is written down in
  `docs/encryption.md`: hand-rolled AEAD is the one thing worse than a crate.
  Anything else still needs an argument.
- **Nothing the bot writes down is in the clear.** The log, the analysis
  database, the personas and the cards are sealed, and no key means no start.
- **One personality, assembled once.** The bot has a single character for the
  whole run, and the system turn is built at startup and does not move
  afterwards. Anything that would make the front of the prompt differ per
  message or per speaker is paying three to five times decode for it, which is
  why lore goes in the tail and `{{user}}` is not a sender's name.

## In flight

Revised 2026-12-12 late, at 0.16.0. Eight versions shipped that day, and the
laptop found three things no test here could: a duplicate config table, a chat
template that refuses a second system message, and a model that recites its own
appearance when two prompts describe it.

| Item | State |
|---|---|
| wonderland | running today's build; the config needs `names = ["Crawly"]` and `mention_people = true` deleted before the next restart, since `[signal]` now refuses unknown keys |
| The database key | plaintext still on disk and the TPM copy works, so nothing was lost. **Still no copy off the machine**, which is the one thing left to do about it |
| TPM key across a reboot | never tested, and the only way to find out costs nothing while a plaintext copy exists |
| Dinah's card | the first version is live. The rewrite (second person, no collar, no `{{original}}`) is built and unverified on the device |
| What a card costs | `/tokenize` is **not on that build**, so sizing falls back to characters. Every request now prints `N prompt + M completion tok`, which answers it from one message |
| Metrics endpoint | `listen = ":9099"` is not a bindable address, so it never came up. One character fixes it |
| Vision | `vision.url` is set and the vision unit serves the abliterated 2B with no paired projector, so this is the pairing question running live and unobserved. Send it a picture |
| End-to-end picture test through Signal, six cases | waiting on the above |
| Prompt token count for a real photo, to decide `-c 4096` | the one number never measured |
| Personas | **on** as of tonight, with `across_groups = true`, so collection is running in every group the account is in |
| Telling the rooms | done out of band, by hand. Announcing it from the bot on first collection was written, tried and **dropped by decision**: a code path that posts unsolicited into every group, for something already handled. The notice still goes out on the first `/persona refresh` in a room |
| `in_replies = true` measured on a real group | the number that decides whether a persona is affordable per message |
| `across_groups = true` | on. One identity per person across rooms |
| `in_replies` | still false, so personas are built and never used. That is the next switch, and the one worth watching the per-request token line for |

## A. Finish the monitoring loop

Small, and it unblocks track E.

1. Bring tailscale up on wonderland, set `[metrics] listen` to its tailnet
   address, confirm from the workstation with one curl.
2. Prometheus on the workstation, scraping that one target every 30 s. Retention
   long enough to see a model swap in the graphs, so a year.
3. Four panels: tokens per day split prompt and completion, seconds per reply by
   kind, reported decode rate, declines by rule. The queries are in
   `monitoring.md`.
4. One alert worth having: `increase(chai_queue_dropped_total[1h]) > 0`. A
   dropped message is a question nobody answered.
5. Then settle the open measurement: two copies of a 2B model on one laptop
   (chat on 8080, vision on 8090) produced a load average of 7.25. With graphs,
   `bench.py` can finally answer whether one resident model and no `--cache-reuse`
   beats two with it.

**Done when** a week of traffic is visible without logging into the laptop.

## B. Settle vision

Also small, and mostly already written.

1. Run the probe. Abliterated language model plus stock projector is, as far as I
   can tell, unpublished either way.
2. If it holds, the six-case Signal test and the attachments sweep check.
3. Judge Kimi-VL-A3B-Instruct against it with the same probe image: 3B active so
   roughly the same decode cost, 16B resident, natively multimodal, no
   abliterated build in existence. `setup.sh vision` makes that swap and its
   rollback one command each.

**Done when** the vision model is a decision with numbers behind it rather than
the first thing that worked.

## C. Personas compacted from the group logs

The idea: the day files already hold every group message the bot has seen. Compact
them per person into a persona at three sizes, 200, 1000 and 2000 tokens, plus a
character card, and give the small one to the model as context when that person
speaks.

**Step 1 landed at 0.11.0**, off by default. `core/src/persona.rs` is the module:
`lines_for` reads one person's own messages through `Transcript`, `build` does the
three-size hierarchy with an exact token count from a `Counter`, `card` emits the
SillyTavern V2 shape, and `Vault` keeps one persona and one card per person per
group under 0600. `core/src/consent.rs` plus `Store::forget` are `/forget me`:
the exclusion is written through before anything else happens, the day files are
rewritten without that sender's lines, and `Store::append` consults the list on
every message. `/persona refresh` in a room prints the notice and builds nothing;
the second one builds, and the text comes back as a one-to-one message so the
room sees that something was built and nothing of what it says. `docs/personas.md` is what the feature commits to.

**Step 2 landed at 0.12.0**: collection and analysis, encrypted. `core/src/crypt.rs`
is XChaCha20-Poly1305 with per-record AAD naming where a record lives, and the
log, the analysis database, the personas and the cards all go through it.
`core/src/corpus.rs` is the database the request asked for: each person's own
replies filed under their tag, where a tag is a person in a room, with its own
longer retention. `persona::update` revises instead of rebuilding, carries the
subject's corrections, and runs on the worker only after `idle_secs` of quiet, so
the tick loop that the roadmap was waiting for turned out to be a `recv_timeout`.

What is left: `in_replies` is off until the prefill cost is measured, and the
honest caveat there is that the cached prefix belongs to one speaker rather than
to the thread, so a lively group rotates through prefixes. Nothing has yet been
built from a real log, so the prompts are untested against how people actually
write. And the key is still a file on the same disk as the data until
`systemd-creds` seals it to the TPM, which is a five-minute job on the laptop and
the difference between "encrypted" and "encrypted against a stolen disk".

**The decision below is still the group owner's, and switching the feature on is
what makes it.** A persona
built from someone's messages is a profile of them, derived without their asking,
living on a laptop, and summarising how they come across. The log was justified
as a window for `/summarize`, bounded by retention, holding what a group already
shares with itself. A persona is a different object: it outlives retention, it is
about a person rather than a conversation, and its whole purpose is to be
inferred rather than quoted. That is a call for the group's owner and not for the
code. My recommendation is to announce it in any group it runs in, make `/forget
me` real before the first persona is written rather than after, and keep personas
out of DMs entirely, the same way the log already is.

With that settled, the shape:

- **Source**: `store.rs` day files, `LogScope::Groups` only, per sender per
  group. Never across groups: what someone is like in one room is not evidence
  about another, and merging them is the step that turns a convenience into
  surveillance.
- **Sizing**: llama.cpp serves `/tokenize`, so the sizes can be exact rather than
  estimated from characters. Compact, measure, compact again until it fits.
- **A hierarchy, not three summaries**: 2000 from the transcript, 1000 from the
  2000, 200 from the 1000. Three independent passes over the same log would
  disagree with each other, and the small one is the one that gets used.
- **Cards**: the SillyTavern V2 card shape, because crawly's `tavern.rs` already
  reads it. That makes a persona produced here loadable there, which is the first
  real piece of track D rather than a format chosen for its own sake.
- **Where it goes in the prompt**: immediately after the system prompt, before
  the examples, and byte-stable between messages. A persona that moves or changes
  every turn invalidates the prefix cache on a machine where prefill is three to
  five times decode. That constraint decides the design: regenerate personas
  nightly, never mid-conversation.
- **Commands**: `/persona` shows a person their own, `/forget me` deletes it and
  marks that sender excluded. Never render one person's persona into a reply in
  front of another, which is the leak the DM logging decision already turned on.
- **Cost to watch**: 200 tokens of prefill per reply, on top of history. The
  metrics from track A are what says whether that is affordable.

Reading them is an operator action and not a command: `--personas` lists every
one with its sizes, dates and corrections, `--export-cards` writes the V2 cards
out in the clear, and both need the key, which with a TPM-sealed credential means
borrowing it through `systemd-run`. `/persona` and `/forget me` are both out of
`/usage` now: advertising a profile of somebody to a whole room is the wrong way
to introduce one, and being able to ask a bot to forget you is assumed.

**One identity across rooms landed at 0.15.0**, off by default. `across_groups =
true` gives a person one persona built from every group, filed under a sentinel
room, with the analysis database still keeping one file per person per room
underneath so retention and `/forget me` are unchanged. The group notice swaps
its scope sentence with the setting, and a test asserts the two cannot say the
same thing: a room told "this group only" and then merged was lied to. The
identity itself was never the hard part, since Signal's sender id is already
stable across groups; the separation was the decision.

**Done when** a regular in a group gets replies that fit how they talk, the small
persona is under 200 tokens by `/tokenize`'s count, and `/forget me` leaves
nothing behind.

## D. Interoperability with signal-bot-crawly at module level

Two bots with different goals, coexisting, with duplicated machinery between
them. The goal is that crawly can include chaishire's modules rather than
reimplement them.

**The licence direction is fixed and only goes one way.** Chaishire is MPL-2.0
without Exhibit B, so it is a secondary-licence-compatible form and its files may
be distributed as part of an AGPL-3.0 work. Crawly is AGPL-3.0, which cannot flow
back into MPL files. So: chaishire code into crawly, never crawly code into
chaishire. Anything learned from crawly gets reimplemented here from the idea,
which is how `/stay` and the chunked summariser already arrived.

The shape, in order:

1. **Extract `chaishire-core`** as a workspace crate: `signal` envelope parsing,
   `commands`, `clock`, `store`, `metrics`, `base64`, `http`. Leave `bot`, the
   persona and the config in the binary. Mechanical, and the test suite is what
   proves it moved cleanly.
2. **Two traits where the projects genuinely differ.** `Backend` for completions,
   because crawly talks to Open WebUI with a bearer token and chaishire talks to
   llama.cpp on localhost. `Transport` for send and receive, because crawly has
   its own JSON-RPC client and a TCP option. Command logic then compiles against
   the traits instead of against llama.cpp.
3. **Ship the things crawly lacks**: the chunked map and reduce summariser tuned
   for a small context, the metrics endpoint, the persona cards from track C, and
   the accept rules with their decline reasons.
4. **Keep what must not cross.** Crawly writes no messages to disk, by its
   owner's rule. The store module can be offered and left unused; the core crate
   must not make logging a requirement of using anything else in it.

**Step 1 and 2 landed at 0.10.0.** `core/` holds signal, commands, clock, store,
search, metrics, base64, http and rpc, plus the two config sections those need.
`backend::Backend` is the completion seam, implemented by `llm.rs`, and
`summarize::run` is the map and reduce over it, which is the piece crawly most
plainly lacks. The root crate re-exports the moved modules under their old names,
so the move cost no churn inside the bot.

**Done when** crawly builds with `chaishire-core` as a path dependency and at
least the summariser runs there unmodified.

**The persona module will not be shared, and that is the right answer.** It goes
in core and is written against `backend::Transcript` rather than against the day
files, so it is adaptable by construction. But crawly will probably never enable
it: that bot is zero retention by its owner's rule, with assistance and
moment-to-moment actionability as its priorities, while chaishire is a long-term
observer and opportunist. A module whose whole value is months of accumulated
reading has nothing to offer a bot that deliberately keeps nothing. The trait is
what makes that a configuration difference rather than a fork: a consumer that
wants personas over a live buffer can implement `Transcript` over it and get the
same compaction, at whatever depth it is willing to remember.

## E. A coding harness, with figorch driving a local model

Not Claude behind a Signal front. figorch's value is the gate, and a gate does
not care which model it is gating: a milestone has a goal, a lease of paths and
an acceptance command that fails today, and either the command passes afterwards
or the milestone did not land. That is model-independent, which is what makes a
dedicated coding model on the ThinkPad a real option rather than a downgrade.

**The extension figorch needs, and it is small.** Today it shells out to a coding
CLI. The minimal second backend is a patch protocol rather than a tool loop:

1. figorch sends the brief plus the contents of the leased paths, nothing else.
2. The model returns a unified diff. No tool calls, no file system access, no
   shell. A weak model cannot misuse a protocol it does not have.
3. figorch applies the diff inside the lease, refusing any hunk that touches a
   path the lease does not name.
4. It runs the acceptance command. On failure, the compiler output goes back as
   the next message, up to a fixed number of attempts, then it reports the
   failure with the last error.

That loop is why Rust is the right language to try it on. `cargo build` and
`cargo test` are a verifier, not a smoke test, so the harness can check rather
than trust, and a model that would be too weak to trust is still useful when
every attempt is checked. There is no dedicated Rust coding model worth adopting,
and the search for one is a distraction: the Rust specialisation comes from
putting the type checker in the loop, not from the weights.

**What fits the ThinkPad.** 31 GB of memory, four cores, and decode bound by
memory bandwidth, so the arithmetic picks the model shape before any benchmark
does. A dense 24B at Q4 reads something like 14 GB per token and lands around two
tokens a second. A 3B-active MoE at Q4 reads under 2 GB and lands five or six
times higher while keeping most of a 30B's knowledge, at roughly 18 GB resident.
So the Qwen3-Coder 30B-A3B shape, not the Devstral 24B shape, however well the
dense one reviews. This is the same reasoning that picked Kimi-VL for pictures,
and it will keep being the answer on this hardware.

**Prefill is the real limit, and the lease already solves it.** Decode is a few
hundred tokens of diff. Reading a 500-line Rust file is six to eight thousand
tokens of prefill, which on four cores is minutes before the model has said
anything. So the first milestones must be genuinely small: one file, a cheap
acceptance command, a lease of one or two paths. figorch's lease is not only a
safety boundary here, it is the context budget, and the number to measure first
is prefill tokens per attempt.

**Starting small, in order:**

1. The patch backend in figorch, driven by hand against a local llama-server. No
   Signal, no front model. Done when one real milestone in a small repository
   lands and its `cargo test` passes without anyone editing the diff.
2. The coder model chosen by measurement: prefill tokens per attempt, attempts to
   pass, wall clock per milestone. `bench.py` already measures the two halves.
3. Only then the Signal front: `/code` in a DM, the 2B restating the brief, the
   confirmation step, the result arriving unprompted.

**Where it hooks into figorch, from a read of `harness/src/run.rs` on 2026-12-12.**
Deferred while figorch is itself being upgraded, so this is a survey and not a
plan to apply blind; re-read that file before acting on any of it.

- Reusable as-is: the project profile, the brief, the artifacts directory and
  `events.jsonl`, and most of the gate sequence. Preflight `g0_brief_valid`,
  `g0_caveat`, `g1_checker_present`, `g1_baseline_in` and the baseline
  `run_acceptance` all apply to a local model unchanged, as do post-run
  `g6_scope` and the final acceptance.
- Not reusable: the prompt renderer, which is built around CLI tool permissions;
  the `stream.jsonl` parsing, the compaction detection and the transcript cost
  rollup, all of which are Claude-CLI artifacts. A local run has no dollar cost
  and no compaction, so those become token counts from the backend's own `usage`.
- Not applicable: `g1_check_reachable` and `g2_fan_out`. Allowed tools and worker
  fan-out are meaningless when the protocol is a diff and there is one model.
- Settings belong in `doctrine.json` under their own section, because the runbook
  is explicit that rules live in that file and never in a prompt.
- The patch protocol is the right shape for that repository's own rules rather
  than a convenience: `AGENTS.md` says nothing may be enforced by prompt if the
  supervisor can enforce it, and leases and retry limits are supervisor-side by
  design. A diff applied only inside the lease, with a fixed attempt count and
  the acceptance command as the judge, is that rule taken literally.

**The topology, later.** A minimal front model on the phone or another client for
triage and lease drafting, a thinking or coding model on the ThinkPad, and the
option of a rented box when a milestone is too big for four cores. Renting
changes the economics in one specific way worth noticing: the Signal bot is
always on and therefore belongs on hardware you own, while a coding model is
bursty, minutes at a time, so it is the one piece that rents by the hour without
waste. Keep the two separable from the start, which the patch protocol does for
free since it is an HTTP endpoint either way.

**The boundary, unchanged and written before any of it:**

- Owner only, from a DM, never from a group mention and never while `/stay` is
  active. Prompt injection is already a known open risk, and this is the surface
  where it stops being an embarrassment and becomes an incident.
- Two steps, always. The bot restates the lease and the acceptance command, and
  nothing starts until the reply is an explicit confirmation.
- A repository allowlist in the config, not a path the message supplies.
- Diffs apply inside the lease or not at all.
- Branch only. The bot never pushes, never merges, never opens a pull request.
- A kill switch that works from the phone, and a wall-clock cap per milestone.

**What chaishire itself still lacks for stage 3:**

- **Outbound messages nobody asked for.** Every reply today answers something. A
  milestone finishing twenty minutes later has to arrive unprompted, which also
  finally justifies wiring `resolve_pings` to actually send mentions.
- **Work that outlives the queue.** One worker at depth eight is right for
  replies and wrong for a job that runs for half an hour. A coding job belongs in
  its own slot, so a running build cannot swallow the cat.

Most of this lands in figorch rather than here. Chaishire's share is the front,
the confirmation, and the notification path.

## F. The character from a card

**Landed at 0.13.0.** `core/src/card.rs` reads a V1, V2 or V3 card out of a PNG
text chunk (`ccv3` over `chara`) or a JSON file, and `[character] card` points at
one. Its description, personality and scenario become the system prompt with
`llm.system` as the base that `{{original}}` stands for, its `<START>` blocks
become the demonstration turns, its name is what `/introduce` and `/status` say,
and `chaishire --apply-character` sets the Signal profile picture from its art,
leaving the profile name alone. `deploy/setup.sh character FILE` does the whole installation, with a config
backup and a rollback if the card does not load.

Fixed at 0.14.1, after the first real message: the tail went out as a second
system message, and Qwen3.5's chat template raises `System message must be at
the beginning`, so every reply was a 500. It rides inside the last user turn
now, which is the same position and no role the template objects to. The lesson
is cheap to write down: on this stack the chat template, not llama.cpp, decides
what shapes of message exist.

The design decision that shapes the rest: one personality for the whole run, so
the system turn is assembled once. The lorebook and `post_history_instructions`
therefore go after the conversation rather than in front of it, which is both
where the spec puts post-history and the only place a per-message string can go
without discarding the cached prefix. `{{random}}` and `{{pick}}` are refused for
the same reason. `docs/character.md` is the field mapping and the cost table.

**Installing one over Signal landed at 0.14.0**: attach a card to `/character`
from Note to Self or from an id in `character.owners`, never from a group. It is
validated before anything is written, the reply reports the fixed cost from
`/tokenize`, and under systemd the bot exits so `Restart=always` brings it back
wearing it. That is the honest way to apply a prompt that is assembled at
startup on purpose.

What is left: load Dinah on the laptop, measure her fixed cost with `/tokenize`,
and see whether 400 tokens of character plus a keyed lorebook actually changes
the replies. Until that is done this is machinery with no evidence behind it.

## Carried over, small, each cheap

- DM access by shared group, crawly's `DM_ACCESS=members`. Needs a `listGroups`
  membership lookup with a cache, since it runs per declined DM.
- `/fact-check` on a quoted message rather than only on typed text. Needs the
  quote parsed out of the envelope, which `signal.rs` does not read yet.
- Mention sending wired up, pending the `mention` versus `mentions` wire-format
  probe. Separate from quoted replies, which landed at 0.16.0 and are on by
  default: a quote attaches the answer to the question, a mention notifies the
  person, and only the second one needs that probe.
- The logging re-evaluation already flagged: retention is the only bound on how
  far back a new group member can summarise, the log doubles as the corpus any
  injection would mine, and deleted messages persist in it. The analysis
  database makes this sharper rather than softer, because its retention is
  longer on purpose.
- ~~A tick loop so `/stay` expiring says so~~. Done at 0.13.0: the worker ticks
  every twenty seconds and announces it, and the same loop gates the persona
  revisions behind `idle_secs` of real quiet.

## Order, and why

**Next, in this order.** Everything on the laptop first, because every open
question left is a number nobody has measured:

1. Load Dinah's card on wonderland, either by `setup.sh character dinah.card` or
   by sending it to Note to Self with `/character`, and read `/introduce` and
   `/status` back. Either way it works or says why.
2. Measure the card's fixed cost with `/tokenize`, and the first reply's
   `prompt_tokens` from the metrics endpoint. That is the number that decides
   whether 400 tokens of character is the right size.
3. Confirm the TPM-sealed key survives a reboot, which is the only thing
   standing between "encrypted" and "encrypted against a stolen disk".
4. Run the vision probe, finally, and the photo token count with it.
5. Then `in_replies = true` in one group, with the metrics already running, which
   makes track C's last question answerable.

Then the small carried-over items, which remove surprises.

E stage 1 can start whenever, and does not wait for the tailnet: a patch backend
in figorch driving a local llama-server is a figorch change, testable by hand on
one machine, and it is the cheapest way to find out whether a 3B-active coder is
useful under a gate. Only stage 3 needs the Signal front, and only the rented or
multi-device topology needs the tailnet.

C's machinery is built, which means what is left of it is the part that cannot be
undone by reverting a commit: switching it on in a room with people in it. The
code now makes that a single decision rather than a gradual drift, which is the
most the code can do about it.

D is **out of scope by decision, 2026-12-12**: no work goes into crawly from
here. What survives of it is one-directional and costs nothing to keep: core
stays free of this bot's config and event loop, and the character card is the
shared format, so a card written for one bot loads in the other. If crawly ever
wants the summariser or the persona module, it can take `chaishire-core` as a
path dependency without anything changing on this side.

Next after F is the carried-over list, because each item is small and removes a
surprise, and then the measurements on the laptop, because every remaining
question about cost is a number nobody has taken yet.
