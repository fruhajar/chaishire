# Iterations

Where the project stands and what closes each stage. The working notes behind it
are kept out of the repository; this is the part that commits to something.

## Design rule: minimize work per successful task

Keep the harness small by choosing which work to do, not by counting lines.
Use deterministic code where it suffices. Retrieve only relevant context and
invoke the least expensive specialist that meets the quality target. A model
can propose an action; the harness checks permission and bounds the time,
context and number of calls. Optional capabilities should fail independently.
Keep Chaishire a Signal bot. Extract shared code for future agent-like
harnesses only when a second project needs it.

### Next pass: isolate services on the laptop

1. Map the files, credentials, sockets and network access each service needs.
   Start with the Signal account, database key and downloaded attachments.
2. Test tighter systemd permissions and separate service users. Isolate media
   decoding from the network and credentials. Keep inference local and model
   downloads separate from serving. Aim for no new Rust dependencies.
3. Check reboot, credentials, attachments, card replacement, profile operations
   and deletion. Repeat the [performance comparison](performance.md) before
   and after. Track median and p95 reply time, queue delay, evaluated tokens,
   calls per successful task, CPU and memory alongside answer quality.
4. Keep restrictions that work. Consider rootless containers only for concrete
   gaps. Revisit a rented VM for availability or isolated compute, not as a
   presumed privacy upgrade. Keep Signal credentials and private chat data on
   owned hardware.

## Iteration 1: one laptop, one model, one character

**Status at 0.32.0: the baseline is implemented; validation is open.**
The [performance pass](performance.md) measured cold and warm synthetic
requests on Qwen3.5-2B. It did not establish production latency or select a
new default. The installer still uses Qwen3.5-0.8B on a fresh setup. A
configured model survives reinstall. Vision can use a separate server.

The steps are in dependency order. A step closes when its done-condition is met,
or when it is dropped with the reason written here.

### 1. Choose the chat model

Every later number is specific to the model, so this comes first. Candidates that
survived `deploy/model-try.sh`:

- **Granite 4.0 H tiny**: 7B total, 1B active, 22.7 tok/s decode, and no thinking
  path to suppress.
- **MiniCPM5-15B-A2.5B**: 2.5B active in 9.1 GB, and its template honours
  `enable_thinking`.
- **LFM3-1.7B**: 1.8 GB at Q8, the newest weights that fit.

Ruled out, with the reason, so nobody re-runs them: LFM2.5-8B-A1B (its template
has no `enable_thinking`, so it spends the whole budget thinking and answers
nothing), Ling-mini-2.0 (its register collapsed within a few turns, and the weights
date from 2025), the 3B-active MoEs at 19 GB (prefill under 10 tok/s, so a
900-token prompt is a minute and a half before the first word), and Qwen4-35B-A3B
(31.7 GB at IQ4_XS, which does not fit).

- Run `deploy/model-try.sh --bench --only NAME` per candidate on an idle
  machine. Record the model and build, prefill, decode and clock speed.
- Compare twelve turns using the installed card and sampler. Include a short
  greeting, an ordinary group question, a quote and a follow-up. Record
  cold and warm latency, evaluated tokens, speaker attribution and repetitions.
  This is a manual comparison; `model-try.sh` has no `--chat` option.

**Done when** one model is the default, with its decode and prefill numbers and a
twelve-turn transcript that holds its register, and the sampler values in
`chaishire.example.toml` are re-tuned for it.

### 2. Measure what the character costs

Depends on 1. Compare primes with and without the card, then measure how
many tokens are evaluated on a same-thread follow-up. See [card cost](character.md#cost).

**Done when** the cost table in `docs/character.md` has numbers for the chosen
model instead of estimates.

### 3. Finish the monitoring loop

Independent of 1. A private-network address for `[metrics] listen`, Prometheus on
a second machine, the four panels and the dropped-message alert from
`docs/monitoring.md`. Then settle the open question: whether a resident chat model
plus a resident vision model beats one model and a reload.

**Done when** a week of traffic is visible without logging into the laptop.

### 4. Settle vision

A fixed image set that includes the pictures refused so far, run through
`deploy/vision-probe.py`. Per image, per model: described or refused, the refusal's
wording, seconds and prompt tokens. The control is the non-abliterated base model
with the same projector, because it separates the abliteration's effect from the
image path's own. Candidates: the current pairing, Qwen3-VL-2B Heretic, LFM2.5-VL-3B
Heretic, Granite Vision 4.1 4B Heretic and MiniCPM-V 4.6 Heretic.

**Done when** the vision model is chosen with numbers behind it, and every refused
picture is explained rather than worked around.

### 5. Personas in replies, or not

Depends on 1 and 3. `in_replies = true` in one group whose members have been told,
as `docs/personas.md` requires, with the metrics running for a week.

**Done when** the small persona is under 200 tokens by `/tokenize`, its prefill cost
per reply is measured, and the setting is decided either way and recorded here.

### 6. The sealed key across a reboot

Operational, and cheap now that the key is backed up elsewhere.

**Done when** the TPM-sealed credential has opened the database after a cold boot.

### 7. The carried-over four

These are open decisions, not features of 0.32.0.

- `/fact-check` currently searches its argument. Decide whether an empty
  argument should resolve an explicit reply parent, and what to do if the
  original is unavailable. Reading a quote is not consent to send it to search.
- DM access for people who share a group. Today `allow_dm` is an explicit list.
- Outgoing Signal mentions rather than rendered names.
- Decide how much retained history a new group member may summarize. The bot
  handles remote deletions it receives and disappearing-message timers, not
  local deletions on another device. Retained text can influence later replies.

**Done when** each has landed or been dropped with a reason.

### 8. Close

The README describes the deployed model and its measured numbers, not the 0.8B
installer default alone. Record the test results and outstanding limitations.
Then tag it. 1.0.0 is the natural number for a closed baseline.

Two tracks leave iteration 1 by decision. Sharing modules with signal-bot-crawly is
out of scope, though `chaishire-core` stays free of this bot's config so the option
costs nothing to keep. The coding harness moves into iteration 2.

## Iteration 2: minimalist models, more than one

This is a theory to try out, not a build plan. Once iteration 1 has fixed the chat
model, the question is what several small models can do together that one cannot,
on hardware where two models generating at once each run at half speed.

That last clause is the constraint everything below is judged against. Decode here
is bound by memory bandwidth, so on one machine a mesh of models is **routing, not
parallelism**. Real parallelism needs a second machine.

Each experiment is a question with a measurement attached, and nothing reaches the
live bot without its number.

### Per-job routing, the foundation

Named backends in the config, and a mapping from job type to backend: chat, task,
summarize, persona and vision. Vision already runs as a second backend, so the bot
is a two-model mesh today, and `backend::Backend` in core is the seam for the rest.

*Question:* do `/summarize` and persona building get better on a slower, stronger
model while chat stays fast? *Measure:* quality on fixed inputs, wall clock, and the
latency it adds to chat when both are busy.

### Per-request model selection

A router that picks a backend per message. In order of cost: rules (the command,
an attachment, length, language), a tiny classifier model with a cacheable prompt,
or the chat model routing itself through a tool call.

*Question:* does the routing pay for its own prefill? *Measure:* accuracy on a
labelled set of fabricated messages, and the latency it adds. A router has to cost
less than the mistake it prevents.

### Splitting a request across models

The summariser's map and reduce is already a split. The general form is a small
model that extracts, retrieves or drafts, and the chat model composing the result
in the character's voice.

*Question:* does a split beat one model on quality per second? *Measure:* against a
single-model baseline on the same inputs.

### General questions

A fixed question set covering facts, arithmetic, short reasoning, Czech and
English, and questions where "I don't know" is the right answer. Scored blind,
across the minimalist candidates, with and without search grounding.

*Measure:* accuracy, refusals, and above all the confident-wrong rate, which is the
number that matters for a bot people will take at its word.

### Coding

figorch's runner adapter, from its 0.3.0, makes a local model a runner without any
change to figorch itself. The protocol is a patch: the brief and the leased files go
in, a unified diff comes out, and `cargo test` judges it.

*Question:* which minimalist model lands small Rust milestones with the type checker
in the loop? *Measure:* attempts to pass, prefill tokens per attempt, and wall
clock. The boundary is unchanged: owner only, from a DM, two steps with an explicit
confirmation, branch only, and never a push.

### Models cooperating on one answer

Speculative decoding and multi-token prediction heads: a draft model proposes
tokens and the target verifies them in a batch. That is the one case where two
models on one box beat one. It helps decode and not prefill, so it is an experiment
for `model-try.sh --draft` rather than a stage of its own.

### A second machine

A GPU workstation as an opportunistic node over a private network, with the laptop
always on and falling back to local work when the workstation sleeps. The phone-side
front model from the original iteration 2 sketch is a variant of this. It depends on
iteration 1's step 3, which provides both the network and the instruments.

The rule for any remote node is that it receives one job's prompt and nothing else.
The sealed corpus is never decrypted and shipped wholesale, and chat and personas
stay on hardware the owner controls. A rented machine is acceptable only for the
bursty coding job, which handles code rather than anyone's messages.

### What iteration 2 must not break

Keep the default log group-only, private records sealed and identifying data
out of metrics. Keep inference on owned hardware. One Signal identity and a
stable character must not mean sharing private history between rooms. Any
new backend must respect the same isolation and invalidation rules.
