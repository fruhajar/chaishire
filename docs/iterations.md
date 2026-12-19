# Iterations

Where the project stands and what closes each stage. The working notes behind it
are kept out of the repository; this is the part that commits to something.

## Iteration 1: one laptop, one model, one character

**Status at 0.25.0: code-complete, not closed.** Everything iteration 1 set out to
build exists: the bot, the sealed log and analysis database, personas, the
character card, vision, metrics and the model harness. Its closing conditions were
always measurements, and most of them have not been taken. So almost nothing below
is new code. It is the measuring that turns machinery into a decision.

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

- `model-try.sh --bench --only NAME` per candidate, on an idle machine, so decode,
  prefill and the CPU clock land on one line.
- A twelve-turn conversation per candidate, on the installed card, with the shipped
  sampler. **New code, small:** `model-try.sh --chat N` drives N turns and feeds the
  replies back in, so the comparison is a transcript and not an impression.

**Done when** one model is the default, with its decode and prefill numbers and a
twelve-turn transcript that holds its register, and the sampler values in
`chaishire.example.toml` are re-tuned for it.

### 2. Measure what the character costs

Depends on 1. The card's fixed cost by `/tokenize`, and the first reply's
`prompt_tokens`.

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

Container work, independent of everything above.

- `/fact-check` on a quoted message. `signal.rs` has read quotes since 0.16.0, so
  this is the command reading `inc.quote`.
- DM access for anyone who shares a group with the bot, through a cached
  `listGroups`.
- Sending real mentions, after probing which wire format signal-cli accepts.
- The logging re-evaluation: retention is the only bound on how far back a new
  member can `/summarize`, deleted messages persist in the log, and the log is the
  corpus a prompt injection would mine. This one closes as a written decision here,
  plus whatever code it implies.

**Done when** each has landed or been dropped with a reason.

### 8. Close

The README describes the deployed model and its measured numbers, not the 0.8B
default it was first written around, and the test and line counts are current.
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

The invariants iteration 1 was built under all carry over. It is a helper and not
an assistant. Inference stays on owned hardware. One-to-one messages do not reach
the disk. Nothing written down is in the clear, and nothing identifying leaves in
telemetry. There is one personality, assembled once, which in a mesh means only the
chat node carries the character, with a byte-stable system turn and its own prefix
cache.
