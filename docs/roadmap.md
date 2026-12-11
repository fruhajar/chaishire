# Roadmap

Written 2026-12-11, at 0.9.0. Ordered by what unblocks what, not by what is most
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
- **Few dependencies.** serde, serde_json, toml. A new crate needs an argument.

## In flight

| Item | State |
|---|---|
| Vision pairing probe, abliterated weights against the stock projector | handed over, unrun |
| End-to-end picture test through Signal, six cases | waiting on the probe |
| Prompt token count for a real photo, to decide `-c 4096` | the one number never measured |
| First CI run | pushed but never executed |
| Metrics endpoint on the laptop | shipped, not switched on: no tailnet yet |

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

**Decide first, because the rest is wasted work if the answer is no.** A persona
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

**Done when** crawly builds with `chaishire-core` as a path dependency and at
least the summariser runs there unmodified.

## E. A coding harness with the local model as its front

The largest, and last for a reason. The idea: a message to the bot starts real
work on a repository, with figorch gating it.

What the 2B model is for, and what it is not. It is the front: it turns a
sentence typed on a phone into the shape figorch demands, which means a goal, a
lease of paths, and above all an acceptance command that fails today. Its most
useful behaviour is refusing, because figorch's own runbook says a milestone
without an acceptance command is not a milestone, and a 2B model is perfectly
capable of noticing that one is missing. It does not write code, it does not
choose what to run, and its output is never executed. It fills fields that
`figorch plan-check` then validates.

Where things run. Not on the laptop: four cores cannot host a coding agent, and
the repositories live on the workstation. So the laptop is the front end and the
workstation is the executor, which makes track A's tailnet a hard dependency
rather than a convenience.

The boundary, written before any of it:

- Owner only, from a DM, never from a group mention and never while `/stay` is
  active. Prompt injection is already a known open risk, and this is the surface
  where it stops being an embarrassment and becomes an incident.
- Two steps, always. The bot restates the lease and the acceptance command, and
  nothing starts until the reply is an explicit confirmation.
- A repository allowlist in the config. Not a path the message supplies.
- Branch only. The bot never pushes, never merges, never opens a pull request.
- A kill switch that works from the phone, and a run that dies on its own after a
  wall-clock cap.

What it needs that does not exist yet:

- **Outbound messages nobody asked for.** Every reply today answers something. A
  milestone finishing twenty minutes later has to arrive unprompted, which also
  finally justifies wiring `resolve_pings` to actually send mentions.
- **Work that outlives the queue.** One worker and a depth of eight is right for
  replies and wrong for a job that runs for half an hour. A coding job belongs in
  a separate slot with its own state, so a running build cannot swallow the
  cat.

**Done when** a milestone can be started from a DM and its acceptance result
comes back unprompted, with nothing the front model wrote having been executed.

## Carried over, small, each cheap

- DM access by shared group, crawly's `DM_ACCESS=members`.
- `/fact-check` on a quoted message rather than only on typed text.
- A tick loop so `/stay` expiring says so, instead of expiring lazily.
- Mention sending wired up, pending the `mention` versus `mentions` wire-format
  probe.
- The logging re-evaluation already flagged: retention is the only bound on how
  far back a new group member can summarise, the log doubles as the corpus any
  injection would mine, and deleted messages persist in it.

## Order, and why

A and B first because they are nearly done and A is a dependency of E. Then the
small carried-over items, which remove surprises. Then C, because it is the most
interesting and the privacy decision in front of it is the one thing on this page
that cannot be undone by reverting a commit. Then D, which is mostly mechanical
once C has shown what belongs in a shared core. E last, and only once the tailnet
and the outbound-message path exist.

If crawly interop becomes the priority instead, D can move ahead of C: the cost
is that the persona module is then written twice, once here and once in the core
crate.
