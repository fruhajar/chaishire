# Chaishire

A Signal bot backed by a local model. The Cheshire Cat: everpresent, occasionally
useless, grins a lot.

A companion to [signal-bot-crawly](https://github.com/hajekad/signal-bot-crawly),
built for the opposite end of the hardware. Crawly is the full assistant: a 20B
behind Open WebUI with an agent loop, tools and image generation. Chaishire is
the helper: one small model on a few CPU cores, answering when named and going
quiet again, where the design problem is what still works when every reply costs
seconds. The optional local sentence encoder comes from Crawly.
[docs/from-crawly.md](docs/from-crawly.md) sets out the
division of labour, what each took from the other, and what is actually still
missing here.

Iteration 1 is one laptop doing everything. The three pieces talk over stable
interfaces, so iteration 2, several small models routed per job and per request
and perhaps a second machine, is an addition rather than a rewrite.
[docs/iterations.md](docs/iterations.md) lists what closes iteration 1 and what
iteration 2 will try:

```
  Signal network
        |
  signal-cli daemon ---- unix socket, JSON-RPC 2.0 ---- chaishire
        |                                                |    |  \
  its own number, or a                                   |    |   `--- SearXNG
  linked device on yours      HTTP /v1/chat/completions --'    |        (optional)
                                      |                        |
                                llama-server          JSONL message log
                                                      (for /summarize)
```

`chaishire` is about 2300 lines of Rust over `serde`, `serde_json` and `toml`. No
async runtime, no HTTP crate, no TLS: every socket it opens is on loopback or a
unix path, and the one that leaves the box is signal-cli's, which brings its own
encryption.

## What it does

- **Summoned, not listening.** On its own number with `mention_only`, it answers
  when the account is @mentioned in a permitted group, and stays quiet otherwise.
  A mention of somebody else, or one carried inside a quoted message, is not an
  address.
- **Or riding on your own number**, as a linked device, where Note to Self
  becomes a private command channel and the trigger word `chai` gates everything
  else. Both modes are config, not code.
- Eleven slash commands, from `/joke` to `/summarize`, listed below.
- **Everything it writes down is encrypted at rest**, and it refuses to start
  without a key rather than log in the clear.
- Logs what it sees so `/summarize` can look back further than the few turns it
  keeps in memory.
- Sends a read receipt and a typing indicator so you know it picked the message up.
- **Answers in a group as a reply to the message that asked**, so the question and
  the answer stay attached when several people are talking. `quote_replies = false`
  turns it off, and a one-to-one chat is never quoted.
- **Every message it declines says why** in the journal. Silence with no reason
  printed means the message never arrived, which is a different problem.

## Commands

Slash commands work in any thread the bot answers in, behind whatever addresses
it there: `chai /news prague trams` with a trigger word, `@Chaishire /news prague
trams` with `mention_only`, or plain `/news prague trams` in Note to Self. `!` is
accepted as well, so the older `!help` and `!reset` keep working.

| Command | Needs | What it does |
|---|---|---|
| `/usage` | nothing | lists these, generated from the command table |
| `/introduce` | nothing | name, model id, host, version, and whether search is on |
| `/joke [topic]` | model | one joke |
| `/pun [topic]` | model | one pun, asked for as wordplay rather than as a joke |
| `/news <topic>` | search | headlines, verbatim, no model in the path |
| `/fact-check <claim>` | search + model | SUPPORTED, CONTRADICTED or UNCLEAR, then why, from search results |
| `/summarize [window]` | log + model | this thread over `6h`, `2d`, `today`, `yesterday` or `2026-12-01..2026-12-03`; default 12h, group threads only by default |
| `/stay [minutes]` | nothing | answer this thread without being named, for a bounded while |
| `/shut` | nothing | stop staying |
| `/reset` | nothing | forgets the thread's context, leaves the log alone |
| `/avatar [show\|me\|@someone]` | vision | describes a profile picture, its own by default; `show` posts its own into the chat |
| `/status` | nothing | backend, context, log days, search |

Three commands are deliberately not in `/usage`. `/character` is owner-only.
`/persona [refresh|correct <what is wrong>]` sends you, privately, the short note
the bot has gathered about you in this group, and builds, revises or corrects it;
it is off by default and advertising a profile of somebody to a whole room is the
wrong way to introduce it. And `/forget me` works anywhere: it deletes every persona of
yours, drops your tags from the analysis database, removes your messages from the
log and stops the collecting. Being able to ask a bot to forget you is assumed,
and a list is for what somebody would not otherwise guess.

Three deliberate choices in there. `/introduce` is assembled from config rather
than generated, because asking a 0.8B what it is produced a confident claim that
Google built it. `/news` prints titles and links without passing them through the
model, because a model this small asked to digest news invents sources. And
`/fact-check` must answer `SUPPORTED`, `CONTRADICTED` or `UNCLEAR` as its first
word: a leading token is far harder for a small model to hedge than a sentence
is, and it says plainly enough that the answer came from search results rather
than from the model's own knowledge.

### Staying

`/stay` suspends the mention requirement in one thread, so the bot answers plain
messages, and `/shut` ends it. `/status` says how much is left.

It is bounded on purpose. `stay_minutes` is the default and `stay_max_minutes`
the ceiling an argument cannot exceed, because while staying **every** message in
that thread goes to the model: that is CPU on four cores, a reply blocking the
loop each time, and the widest injection surface the bot has, since nobody has
to address it for its output to be steered. `stay_max_minutes = 0` disables the
command outright.

It lives in memory, so a restart leaves the bot summoned rather than listening.
Expiry is announced: the worker ticks every twenty seconds and says when its
while is up, so a thread it has quietly stopped listening to no longer looks
exactly like a thread it is ignoring.

### The character, from a card

The personality can come from a Tavern character card instead of from the config:

```toml
[character]
card = "$HOME/.config/chaishire/character.card"
```

or `deploy/setup.sh character ~/dinah.card`, which also sets the Signal profile
picture from the card art. The profile name is left alone: the account has a name
somebody chose, and a card is about a voice rather than about who owns the
number. A card can also be sent **over Signal**: attach it to a
`/character` message from Note to Self, or from an id in `character.owners`,
never from a group. The reply says what it will cost by `/tokenize` before the
restart that puts it on. The card's description, personality and scenario become
the system prompt, its `<START>` blocks become the demonstration turns, and its
name is what `/introduce` says.

**One personality for the whole run.** There is no switching and no per-chat
choice, which is the point: the system turn is assembled once at startup and
stays byte-identical afterwards, so exact prefix caching can work. On four cores
prefill is three to five times decode, and a prompt that moves is the most
expensive thing a feature can do here.

That is also why a card's `character_book` and `post_history_instructions` are
sent *after* the conversation rather than in front of it, inside the last turn.
Lore depends on the message, so in front it would invalidate every cached token
behind it; at the back, only the last turn is re-read, and keyed entries cost
nothing at all until somebody mentions the thing. They ride in the user turn
rather than in a second system message because the model's chat template is what
decides, and Qwen3.5's refuses one outright. [docs/character.md](docs/character.md) has the field
mapping, what of the spec is supported, and how to measure what a card costs.

### Voice and length

Two knobs when no card is loaded, and the second one does most of the work.

`[llm] system` carries the character and, at the end where a small model weights
it most, the rules: three sentences, plain text, and a short in-character line
when the message is a gesture rather than a question.

`[[llm.examples]]` is the part that actually lands, and it has one trap: the
model cannot tell an example from a real earlier turn. An example that mentions
a bridge will get answered about that bridge later, to a message about something
else, which is not hypothetical: a tram and a bridge in the examples put trams
and bridges in unrelated replies until they were taken out, and two unrelated
models did it identically. Demonstrate the shape, never a subject. A character
card with any `mes_example` replaces this list entirely, so the same rule
applies there and that is the copy that matters. A model this small copies a
register it has been shown far more reliably than one it has been told about, so
two or three demonstrations of the shape you want (a one-line answer to
affection, a direct answer to a real question, a flat admission of not knowing)
do more than any amount of instruction. They are sent as real turns before the
thread and sit in the reusable prefix until a budget cut or cache reset.

Mind where they go: `[[llm.examples]]` must come after every plain key in
`[llm]`, because TOML quietly makes anything that follows a block part of *that
example*. `max_tokens` after an example block becomes a field of the example, the
file still parses, and the bot refuses to start with `unknown field max_tokens,
expected user or reply`. `chaishire --check` is what catches it, and
`deploy/normalize-config.py` repairs it: it works from the parsed document
rather than the text, so it hoists stolen keys back into `[llm]`, collapses
examples duplicated by a repeated append, and re-emits every section in an order
where nothing can swallow anything. It keeps a `.bak` and refuses to write if any
setting would be lost. Comments are not preserved, which is what the shipped
example config is for.

`/summarize` and `/fact-check` see neither: they use `task_system` at
`task_temperature`, with no examples, because a verdict wants the job done rather
than a voice imitated.

### Pictures and videos

Set `[vision] url` and run the second backend to enable vision. The vision
model privately describes each picture the bot is shown. The chat character
responds to the picture and caption in its own voice. The same sealed message
stores the sender, original caption and separate fallible observations, which
are searchable and expire with the source.

Pictures posted in an allowed, logged group that nobody showed the bot keep
their type ("Sent an image.") but are only described with
`describe_unasked = true`. Off is the default: every photo in a busy group is a
vision call on the same cores as chat, and a description of somebody's picture
is a record they did not ask for. On, a later question can refer back to one. They are never used as the sender's style samples,
interaction preferences, bridge evidence or Signal quote text.

The same applies to videos, including captionless clips and mixed albums.
With `ffmpeg` installed and vision enabled, the bot samples up to six frames
from the opening seconds of supported MP4/MOV and WebM/Matroska files into one
silent JPEG over local pipes. Only the preview goes to the vision server.
`vision.max_bytes` applies to the input (4 MiB by default, hard ceiling of
20 MiB for clips). Missing downloads, larger files and failed previews still
count as media posts, with no guess about their contents. View-once messages
stay out of memory.

**It is a second `llama-server` on purpose.** Pictures do not use the chat
server's private prefix slot.
`deploy/llama-vision.service` runs one on port 8090 from `CHAI_VISION_MODEL`,
which needs a repo that ships an `mmproj` file (the unsloth Qwen3.5 repos do,
which is why the chat unit passes `--no-mmproj`). Without a projector the server can answer
`image input is not supported` to every picture, and the unit refuses to start
on an empty `CHAI_VISION_MODEL` for that reason.

The vision model is whichever repo carries the projector, which is usually a
stock one. To pair a projector with a different
language model, set `CHAI_VISION_MMPROJ` to an `mmproj-*.gguf` path: the unit
passes it through, and the projector should still map into an abliterated model
since that edit does not change the architecture. Unverified, so check the
descriptions stay sane rather than assuming.

Swap either part with `deploy/setup.sh vision REPO:QUANT [MMPROJ]`, which writes
the env file and restarts only the picture server. With no arguments it prints
what is set. A second argument of `-` clears the projector, which is what a repo
that ships its own needs; leaving it off keeps the pairing already in place.

Expect it to be slow. Image tokens dominate the context and the projector runs
on the same four cores, so a photo is tens of seconds, and generation blocks the
worker while it happens. Pictures over `max_bytes` or with failed inference are
marked as images with unavailable details.

One thing that bites: a multimodal `llama-server` validates the model name and
rejects a placeholder, answering `model 'local' not found` in milliseconds, while
the text server accepts the same placeholder happily. Both the bot and the probe
therefore ask `/v1/models` what is being served and send that. `[vision] model`
overrides it.

Check the backend before blaming the bot:

```sh
python3 deploy/vision-probe.py          # --url http://127.0.0.1:8090 by default
```

It generates a red square, posts it, and prints whether the answer contains
"red". The image is built in the script rather than pasted, because a base64
data URL on a command line gets wrapped and corrupted, which looks exactly like
a broken backend. A server with no projector answers with an error rather than a
colour, which the probe prints in full.

Two details worth knowing. An attachment id is used as a file name, so ids that
could escape the attachments directory are dropped rather than sanitised, with a
test for the obvious attempts. And `delete_after` removes **every** attachment the bot is shown, read or not,
because signal-cli downloads and keeps them all. Note the unit deliberately does
not pass `--ignore-attachments`: with it, an envelope lists a picture whose bytes
were never fetched, so the bot is told about a file that does not exist.

### Conversation memory

With an encrypted log and `llm.history_turns` above zero, each logged thread
gets its own retrieval graph. It rebuilds from that thread's retained records,
including delivered answers, after restart. Other threads and the longer-lived
analysis corpus are not chat history. With logging off or outside its scope,
only the short in-memory conversation is available.

Signal reply paths take priority. Shared words and word pairs, their rarity,
authors and mentions provide weaker links; nearby messages are not assumed to
be replies. At idle, evicted exchanges can be consolidated into working notes,
topic aliases and inferred relationships. Working notes are sealed with their
oldest source day and invalidated on deletion or forgetting. Notes derived from
disappearing messages, aliases and inferred links stay in memory only.
Card lore can match the current message and its direct parent. Profile builds
use the subject's own corpus, with relationship labels rather than other
people's quoted text. `persona.in_replies` still controls use of profile notes.
All Signal participants use the same relationship labels, including replies
to the current account. A follow-up to one's own message is identified by
authorship. No account type or status is inferred.

With `signal.quote_replies` enabled, older originals retrieved from the thread
can be selected as real Signal swipe-reply targets, including after a restart.
The model never supplies the author, timestamp or quoted body. A reset,
ambiguous timestamp or withdrawal makes a target unavailable. `/summarize`
uses the logged window, filtering it through the active graph when enabled.
Incoming DMs use the Signal account UUID for private history, independently
of a number-based allowlist. Phone-only requests can still be answered, but
do not reopen or build DM history. Old number-keyed logs are not imported.

### Exact prompt caching

`llm.prompt_cache = true` (default) needs a dedicated local llama-server. Use
the supplied service with one slot. Exact prefix reuse (`cache_prompt`) is
independent of shifted chunk reuse (`--cache-reuse 0`). Secondary RAM caches,
context checkpoints, slot inspection, the web UI and request logging are off.
Do not configure a disk prompt cache or share this server with another client.

On a thread switch or invalidation the bot replaces the private suffix with
a card-only prompt. Tasks, timed inputs, excluded senders and draft revisions
do not retain a private prefix for reuse. After failed cleanup the next request
is cold. This controls logical reuse; it does not guarantee hardware memory
erasure. Nothing replays a cached response. On a synthetic CPU llama.cpp
b13526/Dolphin 3 run, 153 of 159 prompt tokens were reused in-thread, 40
after a switch or reset and zero with caching off. Check the actual server
counters for your model, especially hybrid or recurrent architectures.

### Optional multilingual recall

After `deploy/setup.sh install`, run `deploy/setup.sh memory` to install
the pinned encoder and restart the bot. Reinstalls keep the directory.
Alternatively set `MEMORY_MODEL_DIR` in the service's
environment to a read-only directory containing these two files from
[paraphrase-multilingual-MiniLM-L12-v2 at e8f8c211](https://huggingface.co/sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2/tree/e8f8c211226b894fcb81acc59f3b34ba3efd5f42):

| File | Required SHA-256 |
|---|---|
| `model.safetensors` | `eaa086f0ffee582aeb45b36e34cdd1fe2d6de2bef61f8a559a1bbc9bd955917b` |
| `tokenizer.json` | `2c3387be76557bd40970cec13153b3bbf80407865484b209e655e5e4729076b8` |

This needs roughly 480 MB of disk and extra memory at startup to verify
the files. No downloads at runtime. Missing or invalid files leave sparse
recall in place. The Rust encoder runs on CPU, separately from llama.cpp.
The worker opens one retained source at a time between replies. Each thread
keeps its own 384-dimensional vectors and neighbours in RAM. The query
encoder sees at most 128 tokens per input. The original remains available
for direct replies. No conversation text is cached by the tokenizer.

A third message can get a tentative retrieval boost only if it is already
reachable through authenticated Signal reply edges in the same thread.
Bounded traversal precedes projection onto the arc between the two
endpoints. Require distinct vocabulary from each end plus new information;
retain all supporting path IDs and remove the hint when support disappears.
It is not proof of intent or a new reply edge. In a tuned synthetic replay
with Dolphin 3, top-three support went from 2/8 to 8/8 and exact answers
from 5/16 to 10/16. One of eight overlapping distractors was nominated.

With `persona.enabled` and `persona.in_replies`, the same index can suggest
tentative interaction preferences in groups. It compares contrasting examples
of planning, reasoning, collaboration, support and reply length. Two distinct
untimed examples from the same verified Signal account in this thread, at
least 30 minutes apart in the last 90 days, are required. Conflicting evidence
can suspend a hint. These are uncertain interpretations, not identity facts;
the first-person filters cover fewer languages than retrieval and can miss
negation or irony. No separate profile is saved. Deletion, expiry, `/reset`
and `/forget me` invalidate the corresponding semantic context.

Repeated phrases carry less weight when selecting related messages or samples
for profile builds and revisions. The original log and direct reply path stay
intact. For substantial overlap or ongoing quoted exchanges, a private editing
pass may compare a draft against up to four recent answers. This can add one
local inference. Failed checks keep the draft; they don't silence the bot.
In groups, the prompt distinguishes ordinary `/stay` traffic from mentions
and known replies to the bot. Identical delivered replies appear in full once
per model window, with later occurrences referenced in place. Character
examples and the original records remain intact.

`/reset` clears the thread's working context and records a boundary. Only an
explicit reply can recover the older branch. `/summarize` still uses the
requested log window. `/forget me` also invalidates affected working memory.
Signal timers on newly received messages limit their lifetime; disappearing
messages don't enter long-lived profiles. Remote deletes are matched against
the sender, thread and target timestamp. Earlier logs lack these Signal fields.
The bot checks for pending withdrawals before tokenizing or sending private
conversation context to the model, including retries, and before delivery.
Expiry is checked per thread, so one room's timer cannot block another room's
reply or summary.

Set `llm.context_tokens` to the server's per-slot capacity. Chat requests reserve
generation space and estimate template overhead before sending. Older pairs,
examples and optional context can be omitted to fit the live request.

### The message log

`/summarize` needs messages the bot was never asked to answer, so it appends what
it sees to `~/.local/state/chaishire/log`, one encrypted `.chai` file per local day,
including messages in threads it stays silent in. The directory is 0700 and the
files 0600, `retention_days` is enforced rather than advisory, and commands are
filtered out of a transcript before the model sees it so summaries do not
summarise their own invocations.

A window too long for one pass is summarised in parts and the parts combined,
rather than being truncated: `store.summary_chars` sizes each part and
`store.max_chunks` caps how many, because each part is a model call and four of
them on a 2B is a minute of waiting. The reply says how many messages, how many
parts and how long it took, and says so explicitly when the cap dropped the
oldest parts.

**`store.scope` decides what reaches the disk, and the default is `groups`.** A
group transcript is already shared with everyone in that group, so logging it
tells nobody anything new. A one-to-one message is shared with nobody, which
makes it the thing whose exposure would be a betrayal rather than an
inconvenience, so DMs and Note to Self stay in memory and `/summarize` says so
when asked in one. `all` includes them, which is only reasonable on an account
nobody else messages; `none` writes nothing, like `enabled = false`.

One honest caveat about group logging: Signal does not give a new member the
conversation from before they joined, but this log does, so somebody added to a
group today can `/summarize 2d` and read yesterday. `retention_days` is the only
bound on that. Lower it, or keep the bot out of groups where that matters.

### Profile pictures

Signal hands the bot's account every profile picture of everyone it talks to,
which is why `/avatar` is reasonable and why what it will look at is narrow: its
own, the asker's with `/avatar me`, or somebody they `@mention`, which is itself
proof that person is in the room. Never a bare identifier, because "describe this
uuid's picture" is a lookup tool and this is a cat in a group chat. The bytes go
from signal-cli straight to the vision model without touching disk.

`/avatar show` posts its own picture into the chat instead of describing it. That
one does use a file, because signal-cli takes attachments by path, written where
the daemon can read it and deleted as soon as it has gone.

Setting the account's own profile is deliberate and separate, never a side effect
of a card or a message: `chaishire --apply-character` takes the picture from the
card art, `--set-name NAME` the name, and `--set-about TEXT` the line underneath.

### Encryption at rest

The message log, the analysis database, every persona and every card are sealed
with one key: XChaCha20-Poly1305, a fresh random nonce per record, and additional
authenticated data naming the day, the person and the room a record belongs to,
so a sealed record cannot be moved anywhere else. `crypt.required = true` is the
default, which means no key is a refusal to start rather than a warning in the
journal.

The key is looked for in a systemd credential, then `$CHAI_DB_KEY`, then a 0600
key file. Only the first is not handed over with the disk, because `systemd-creds`
can seal it to the machine's TPM; `chaishire.service` ships that line commented
with the one command that sets it up. `chaishire --keygen` writes a key file and
will not overwrite one.

This is the one place the few-dependencies rule loses, and deliberately:
`chacha20poly1305` and `zeroize` rather than hand-rolled AEAD, because
constant-time tags and nonce handling are exactly the code that looks right and
is not. [docs/encryption.md](docs/encryption.md) has the threat model, what it
does not protect, the migration path for plaintext day files and what losing the
key costs.

### Personas

Off by default, and that is a decision rather than a placeholder: a persona is a
short profile of a person, inferred from what they wrote without their having
asked for it, and it outlives the retention window the messages themselves get.
[docs/personas.md](docs/personas.md) is what the feature commits to, and it is
worth reading before `persona.enabled = true`.

What the code enforces, so that none of it rests on good intentions: group
threads only, a person's own messages only, never merged across groups, never
shown to anybody but the person themselves (the text comes back as a one-to-one
message, and the room sees only that something was built), and the group is told
once in the room before the first persona in it is built. `/forget me` deletes every persona
of that sender in every group, removes their messages from the log day files, and
adds them to an exclusion list the log writer consults on every append. The lines
are gone, not flagged.

Collection and analysis are two stores. The analysis database keeps each
person's own replies filed under their tag, where a tag is a person in a room,
with its own retention of 180 days: that number is
the real answer to how long the bot remembers somebody, so it is a choice rather
than a side effect of the log's two weeks.

Three sizes, 2000, 1000 and 200 tokens, each compacted from the one above it
rather than from the log a second time, and counted by llama.cpp's `/tokenize`
rather than estimated from characters. After the first build a persona is revised
rather than rebuilt, from itself plus whatever has been said since, while the
worker has had nothing else to do for five minutes. `/persona correct <what is
wrong>` puts the subject's own words on the record, and they are carried into
every later revision and outrank anything inferred. `across_groups` is retired:
old configs still load, but merged profiles aren't used in chat. Without a database
key, `crypt.required = false` allows running with persistent logging off.
Cards use the SillyTavern V2
shape, which is what crawly's `tavern.rs` reads, and
`deploy/setup.sh cards DIR` is how one gets out in the clear.

### Who is talking

At startup Chaishire uses the self-hoster's Signal profile name, matching
the account's UUID. Set an entry for your own UUID or number in `[names]`
as a fallback. Chat, summaries, private reviews and vision use one identity.
Changing the model or character changes the voice of that same account.

Group chat is real and ongoing. The character is a peer with its own interests
and opinions and takes people at face value. Only explicit instructions in the
configured persona can put it into roleplay.
A gap, a completed task or a change to `/stay` is not a departure. The opening
address is distinct from later mentions, including a mention of the character
as the subject. Only successful Signal quotes count as reply parents.

In a group the model is told who wrote the message. Ordinary turns reach it
as `Name: text`, and other people's `@mentions` are rendered as `@Name` rather
than deleted. Without that it answered **as** other people, fluently and in the
first person, because Signal sends a mention as a placeholder character plus a
list of ids, and deleting the placeholder left a message that addressed nobody in
a room where several people were talking in character.

Names come from Signal's own profile name, remembered per sender as messages
arrive, with `[names]` overriding and the tail of the identifier as the last
resort. The label is the last turn in the prompt, so it costs nothing in cached
prefix.

Transcripts are rendered with names, not identifiers: `[names]` in the config
wins, then whatever display name Signal attached to the sender, then the last
four characters of the identifier. That order matters because with phone number
privacy the identifier is a bare UUID.

### Search

`/news` and `/fact-check` need a SearXNG instance, configured in `[search]`.
Left empty, both commands say they are unavailable, which is the default. See
[deploy/searxng.md](deploy/searxng.md), including the two settings without which
every query comes back 403.

For an instance behind HTTPS, including someone else's, `search-proxy.service`
terminates TLS on loopback, because chaishire refuses a non-`http://`
`search.url` rather than carrying a TLS stack. Put the address in
`SEARXNG_UPSTREAM` in `~/.config/chaishire/env`, where it stays out of shell
history and process arguments, and point `search.url` at `http://127.0.0.1:8088`.
With no upstream set the unit exits cleanly and stays stopped.

Search is the only thing here that leaves the machine, and on a third-party
instance the operator sees the query text and your address. `/news` topics and
`/fact-check` claims go out; ordinary messages and `/summarize` never do.

## Hardware

Any Linux machine with a few cores and enough RAM for the model. No GPU is needed,
and the tuning assumes there is none. Two numbers decide what runs:

- **Decode** is bound by memory bandwidth divided by the weights read per token,
  so on a CPU it is predictable from file size alone. That is why a mixture of
  experts with a small active count decodes like its active size and not its total
  size; [Trying models](#trying-models) is built on it.
- **Prefill** is bound by compute, and on a CPU it is only 3 to 5 times decode,
  instead of the 20 to 50 times a GPU gives. Every token of character and history
  is paid for again whenever the prefix cache misses, so prompt size matters far
  more here than on a GPU.

Measure rather than estimate:

```sh
python3 deploy/bench.py                                         # decode, prefill, clocks during the request
python3 deploy/sweep.py --budget 20 --history 600 --tokens 150  # largest model inside a reply-time budget
deploy/model-try.sh --bench                                     # fetch, load and measure candidates
```

`sweep.py` reports two reply times: the wait for the answer the model chose to
write under chaishire's own system prompt, and the wait at a fixed length. They
differ by how much a model rambles, and that gap matters more than throughput. A
model that holds "at most three sentences" is fast for a reason that has nothing
to do with tok/s.

Three things cost real throughput and are worth checking on any machine:

- **Mismatched RAM modules** can drop the memory controller to the slower speed of
  the pair, and decode follows memory speed directly.
- **llama.cpp's CPU backend dispatch** can pick a build older than the CPU supports,
  AVX2 where AVX-512 is available. Check with
  `grep -o 'libggml-cpu-[a-z0-9]*\.so' /proc/$(pgrep llama-server)/maps`.
- **Check actual prefix hits.** The text service passes `--no-mmproj` and
  `--swa-full`. Model architecture and llama.cpp version affect reuse.

`deploy/setup.sh` installs `unsloth/Qwen3.5-0.8B-GGUF:Q4_K_M` as a small, fast
default. The model name lives in one place, `CHAI_MODEL` in
`~/.config/chaishire/env`, and `deploy/setup.sh model REPO:QUANT` changes it.

## Setup

Any Linux distribution with systemd works. On a laptop, set the power profile so
it does not suspend or throttle under sustained load, since a reply is minutes of
full-core work and a sleeping machine answers nobody.

### 0. Get the code onto the laptop

```sh
git clone https://github.com/fruhajar/chaishire.git ~/chaishire
```

Updates afterwards are `~/chaishire/deploy/setup.sh update`, which fetches,
discards the `Cargo.lock` churn a local build leaves behind, fast-forwards and
reinstalls. It refuses if anything other than that is modified, so it cannot eat
work you did on the laptop. Nothing in the repo holds your configuration: that lives in
`~/.config/chaishire`, so a clone or a pull never touches it.

Working from an unpushed copy instead, rsync honours `.gitignore`, which keeps
the build artifacts and your real `chaishire.toml` behind. The trailing slashes
matter:

```sh
rsync -av --filter=':- .gitignore' /path/to/chaishire/ you@laptop:~/chaishire/
```

Either way, build on the laptop rather than copying a binary, which
`deploy/setup.sh install` does for you in step 4. Same architecture, but a binary
built against a different glibc is a pointless thing to debug.

### 1. Prerequisites

```sh
deploy/setup.sh check
```

`check` also runs `chaishire --check`, which parses the config and prints what it
means (who it answers, which model, log scope, search and vision on or off)
without touching Signal or the backend. Run it after every config edit: a
misplaced key is valid TOML but a startup failure, so the alternative is reading
the journal during a crash loop.

- **signal-cli** 0.14.x, which needs **JRE 25+**. Either install a JRE and the
  signal-cli tarball into `/opt`, or take the GraalVM native build from the
  releases page and skip Java entirely.
- **llama.cpp** for `llama-server` (distro package, or build it).
- **cargo** to build this.
- **python3**, for `setup.sh groups`, `deploy/rpc.py`, `bench.py` and `sweep.py`.
- **qrencode**, only for the linking step.

### 2. Give it a Signal identity

Two ways, differing in config only. **Its own number** is what this is built
around; a linked device is the cheaper way to try it.

**A. Its own number.** The laptop becomes a primary device for a dedicated
account, so the bot sees only the groups you add it to. Needs a number that can
receive one SMS, once. The full walkthrough, including which eSIMs work and how
to keep the number alive, is in [Its own number](#its-own-number) below. Once
registered:

```sh
deploy/setup.sh account +1BOTNUMBER   # writes it to both files that hold it
```

**B. A linked device on your own number.** Like Signal Desktop: your phone keeps
working, and Note to Self becomes the private command channel.

```sh
deploy/setup.sh link
```

A `sgnl://linkdevice?...` URI and a QR code appear. On the phone: **Signal >
Settings > Linked devices > +**, scan, wait for it to report success. Then do one
blocking receive so the account is synced:

```sh
signal-cli -a +420000000000 receive
```

> A linked device can decrypt every chat on your account. That is what makes Note
> to Self work, and it is also why the allowlists default to empty. Keep the
> account directory (`~/.local/share/signal-cli`) as private as your Signal app.

### 3. Get a model

```sh
llama-server -hf unsloth/Qwen3.5-0.8B-GGUF:Q4_K_M --jinja --reasoning off \
  --no-mmproj --swa-full -c 8192 -t 4 -lm mmap+mlock --metrics --parallel 1 \
  --cache-prompt --cache-reuse 0 --cache-ram 0 --ctx-checkpoints 0 \
  --no-slots --no-webui --log-disable \
  --host 127.0.0.1 --port 8080
```

Set `-t` to the number of physical cores: using every hyperthread as well is
slower.
`--reasoning off` is the current spelling; older llama.cpp builds want
`--chat-template-kwargs '{"enable_thinking":false}'` instead and warn when they
see it. The equivalent per-request field that `src/llm.rs` sends is a separate
mechanism, and `strip_thinking()` covers the case where neither takes effect.
`enable_thinking:false` matters more than it looks. With thinking on, a small
model on a CPU can spend half a minute narrating before the first visible word.

Measure what the machine actually does before building habits on top of it:

```sh
python3 deploy/bench.py
```

It samples CPU clocks *during* the request, not around it, because an idle
reading tells you nothing. Decode multiplied by the model's file size should land
near the machine's memory bandwidth; materially less means the cores are being
held back rather than the model being too big.

### 4. Configure and install

```sh
deploy/setup.sh install
```

Builds the release binary into `~/.local/bin`, writes
`~/.config/chaishire/chaishire.toml` from the example, and enables three systemd
**user** services: `llama-server`, `signal-cli`, `chaishire`.

```sh
journalctl --user -fu llama-server -u signal-cli -u chaishire
sudo loginctl enable-linger "$USER"   # keep answering with the lid shut
```

Change settings from the command line rather than by hand:

```sh
chaishire config get llm.temperature
chaishire config set llm.temperature 0.6
chaishire config set metrics.listen 127.0.0.1:9099
chaishire config unset llm.top_p          # back to the built-in default
chaishire config show                      # the whole file
```

A change is written only if the bot would start with it, so a misspelt key or a
wrong type is refused with the reader's own error and the file stays as it was.
Comments survive, the previous file is kept as `chaishire.toml.bak`, and the bot
reads its config at startup, so restart it to apply.

It restarts all three rather than relying on `enable --now`, which leaves an
already-running unit alone: that is how a signal-cli daemon ends up still serving
the previous account while everything else has moved on.

Then edit `~/.config/chaishire/chaishire.toml` for groups and DMs:

```sh
deploy/setup.sh groups     # group ids, membership state, via the running daemon
systemctl --user restart chaishire
```

The rest of `setup.sh`, all of which assumes the three user units:

| | |
|---|---|
| `check` | what is missing, and whether the account agrees in both files |
| `account [+E164]` | show or set the number in `env` **and** the toml |
| `model [REPO:QUANT]` | show or switch `CHAI_MODEL`, reload the backend, print what serves |
| `groups` | group ids, flagging `PENDING-INVITE` and `NOT-A-MEMBER` |
| `stop` / `start` | all three in dependency order |
| `units` | reinstall the unit files after editing them |

`deploy/rpc.py` talks to the daemon's socket directly, which is the way to call
signal-cli while the daemon holds the account lock:

```sh
python3 deploy/rpc.py "$XDG_RUNTIME_DIR/signal-cli/socket" updateProfile '{"avatar":"/path/to.png"}'
python3 deploy/rpc.py "$XDG_RUNTIME_DIR/signal-cli/socket" --watch   # raw envelopes
```

### 5. Try it

@mention the bot in a permitted group, or message yourself in Note to Self on a
linked device. Start with `/usage`: it answers locally, so a reply proves the
whole Signal path without involving the model. For a first smoke test without
systemd:

```sh
cargo run -- --config ~/.config/chaishire/chaishire.toml --once
```

`--once` handles exactly one message and exits, which makes a bad socket path or a
dead backend obvious immediately.

## Its own number

A dedicated account makes the laptop a **primary** device rather than a linked
one. Blast radius shrinks to nothing, since it sees only the groups you add it
to, and Note to Self stops being the channel: you @mention it in a group
instead.

### Getting a number

Signal needs a number that can receive one SMS, at registration, and nothing
after that. Three things follow:

- **Data-only eSIMs cannot do this.** Travel eSIMs have no number you can receive
  on. You need a normal prepaid or contract profile with voice and SMS.
- **The SIM never has to be in the laptop.** Put the profile in a phone, receive
  the code there, and signal-cli holds the account from then on.
- **Keep the number alive, by topping up.** Prepaid numbers usually lapse on a
  clock that runs from the last top-up rather than from use, which suits a number
  Signal never touches again. Find your carrier's validity period and set one
  reminder for it. Keep the eSIM profile installed and the activation QR saved as
  well: Signal can demand re-verification later, and that needs an SMS on this
  number.

```sh
# captcha token is IP-tied and expires in minutes, so solve it on this machine
#   https://signalcaptchas.org/registration/generate.html
signal-cli -a +420BOTNUMBER register --captcha signal-hcaptcha...
signal-cli -a +420BOTNUMBER verify 123456
signal-cli -a +420BOTNUMBER updateProfile --given-name Chaishire
signal-cli -a +420BOTNUMBER setPin 0000000000   # registration lock, see below
```

Config changes, no code changes:

```toml
[signal]
account = "+420BOTNUMBER"
self_chat = false                 # no sync transcripts reach a primary device
allow_dm = []                     # no DMs at all
mention_only = true               # answer when @mentioned, and only then
uuid = ""                         # from `signal-cli listAccounts`, see below
allow_groups = ["*"]              # any group it is added to
```

With phone number privacy on, Signal identifies senders by UUID and sends
`sourceNumber: null`, so a DM thread is keyed by UUID and a number in `allow_dm`
will never match: use the UUID the journal prints when it declines. There is no
wildcard for `allow_dm`, deliberately, because a DM is anyone who has the number.
Group mentions are unaffected, since a mention carries the number as well as the
UUID.

`allow_groups = ["*"]` means any group the account is a member of, which is the
right default here: somebody had to add the bot to a group deliberately, and the
mention still has to name it. List ids instead if you want a narrower set. On a
linked device, where the account is in every group you are, keep it to ids.

With `allow_dm` empty and `mention_only` on, an @mention in a permitted group
is the only way to reach the bot. That is the tightest sensible setting: nothing
it answers is ambiguous, and a group it is not listed in cannot summon it at all.
If you want a private channel, make a two-person group with yourself and the bot
rather than opening DMs.

A mention is the address, so the trigger word stops working in those groups, and
`@Chaishire /news prague trams` is how a command is sent. Mentions arrive as a
separate array with a U+FFFC placeholder in the body, which the bot strips before
the model sees it. Clients vary in whether they identify the mentioned account by
number or by UUID. The bot asks the daemon for its own UUID at startup, so this
usually needs nothing; `signal.uuid` overrides it if that lookup fails, and the
startup line says which happened.

The other knob, for a bot whose number people DM directly, is
`trigger_in_dm = false`. Prefer it over `trigger = ""`, which would also make the
bot answer every message in every allowlisted group.

Two hazards specific to a dedicated account:

- **Number recycling.** Whoever is assigned that number after you can re-register
  the Signal account. Set a registration lock PIN and keep paying for the number.
- **The account directory is the identity.** There is no phone holding a copy any
  more: lose `~/.local/share/signal-cli` and the account is gone, every contact
  sees a safety number change, and you re-register from scratch. It also contains
  the keys, so back it up somewhere as private as the laptop:
  `systemctl --user stop signal-cli && tar -czf ~/signal-cli-$(date +%F).tar.gz -C ~/.local/share signal-cli && systemctl --user start signal-cli`
- **Version drift.** On 6 March 2026 Signal enforced SPQR and unregistered every
  account running signal-cli 0.14.0 or older. Signal deprecates with roughly a
  three month window and signal-cli lags one to two months behind it, so updating
  signal-cli is a standing quarterly chore, not a one-off install.

## When it stays silent

Start with everything at once, which is usually enough to see the cause:

```sh
./deploy/doctor.sh
```

It prints versions, unit states, the parsed config, which backends answer and
what they serve, whether the vision server logged a projector, the socket and
group list, disk and memory, and the last couple of hours of declines and
errors. It deliberately prints no message contents and not the search upstream.

Otherwise, in order, because each step rules out a layer:

1. **Is anything arriving?** `ls ~/.local/state/chaishire/log/`. A group message
   is appended before any accept decision, so a file there means messages reach
   the bot and the problem is a rule. Note the limit of this test: under the
   default `store.scope = "groups"` a DM is never written, so an empty directory
   proves nothing about DMs. For those, go straight to the journal.
2. **Did it decline, and why?** `journalctl --user -u chaishire --since "5 min ago"`
   prints a reason for every declined message, up to eight per run: a group not in
   `allow_groups` (with the id it saw, to paste in), a mention matching neither
   the account nor `signal.uuid`, a message mentioning nobody under
   `mention_only`, or a DM without the trigger word.
3. **Is the daemon delivering?** Stop the bot and watch the socket raw:
   `systemctl --user stop chaishire` then
   `python3 deploy/rpc.py "$XDG_RUNTIME_DIR/signal-cli/socket" --watch`. JSON on a
   new message means the daemon is fine.
4. **Is it the account?** The number lives in `env` for signal-cli and in the toml
   for the bot. `setup.sh check` compares them, the binary refuses to start on a
   mismatch, and `setup.sh account` is the only thing that should write either.

Two traps worth knowing before they cost an evening. A running daemon holds the
account lock, so plain `signal-cli` commands block with *Config file is in use by
another instance* while it is up; use `deploy/rpc.py`, or stop the services. And
a manual `signal-cli receive` **consumes** messages, so a message you tested with
by hand will never reach the bot.

## Open risks

Two things known to be unfinished rather than solved.

**Prompt injection.** Every path that reaches the model carries text somebody
else wrote. A group message is attacker-controlled by definition, `/summarize`
feeds a whole transcript, so anyone in the group can write instructions into it
and have them read back later, and `/fact-check` feeds third-party web snippets,
which is the strongest vector of the three.

What limits the damage today is a lack of capability rather than any filtering:
the bot has no tools, no shell, no file access, and can only send to the thread
the message came from, so a successful injection changes the wording of one
reply where it happened. It cannot reach another thread, and it cannot make the
bot act. Three paths also avoid the model entirely or outrank it: `/news` never
shows results to the model, `/fact-check` answers in a fixed verdict vocabulary
rather than free prose, and `/introduce` is assembled from config. What is genuinely
exposed is the trustworthiness of a summary: a steered summary of a real
conversation, presented as a summary, is the realistic attack and nothing here
detects it.

**The log needs re-evaluating.** `store.scope = "groups"` keeps one-to-one
messages off disk, which is the first cut, not the last word. Still open: the log
is also the injection corpus, since text written today is replayed into a model
weeks later; newly added group members can ask about retained history.
Signal does not report local-only deletions on another device.

## Known limits

- One message at a time, but it keeps listening. A reader loop takes messages
  off the socket and one worker answers them, so a 60-second picture no longer
  makes the bot deaf: receipts land, `/shut` arrives, and the queue drains in
  order. Consecutive addressed texts from one sender on the same reply branch
  within four seconds can share an answer. Commands, media and Note-to-Self
  remain separate. Exactly one model call runs at a time, which is deliberate rather than a
  limitation, since the chat and vision backends share four cores and would halve
  each other. The in-memory queue is sealed with a process-only key. A pending
  chat answer waits while anyone in its thread is typing and for ten seconds
  afterwards. A same-speaker follow-up on the same branch can revise that
  private draft; only the delivered reply enters history. Other threads can
  proceed during the wait. Pending messages and drafts do not survive restart.
- Typing indicators expire after about 15 seconds, so a slow answer shows as idle
  before it lands. Fixing it properly needs a re-ping thread.
- Reactions and voice notes are ignored, and non-image attachments are seen but
  not read. Quoted mentions are not addresses to the bot.
- No streaming: the reply arrives whole, after the full generation.
- Reconnection is `Restart=always`. If signal-cli drops the socket, chaishire
  exits and systemd starts it again five seconds later. At startup it waits up
  to two minutes for the socket instead, since the java daemon takes tens of
  seconds to create it and losing that race used to mean minutes of crash
  looping.

## Two crates

`core/` is `chaishire-core`: envelope parsing, the command table, chunked
summarisation, the message log, metrics, HTTP and the JSON-RPC client. It knows
nothing about this bot's config file, persona or event loop. The root crate is the
bot, and `src/lib.rs` re-exports the core modules under the names they had before
the split, so `crate::signal` still means what it always did.

Two traits are the seam. `Backend` is a model that completes text, implemented
here by `llm.rs` over llama.cpp. `Transcript` is a source of messages to read
back, implemented here by the day files, and it exists so that `persona` is not
written against one storage decision: a bot that keeps nothing can satisfy it
over an in-memory window, and gets no persona rather than an error. `Transcript`
also carries `forgotten`, so a request to be forgotten is honoured inside the
module that reads rather than by whoever called it.

## Monitoring

Off by default. One line in the config opens a Prometheus endpoint carrying token
counts, decode rate, queue depth, which accept rule is declining what, and three
cheap host gauges:

```toml
[metrics]
listen = "127.0.0.1:9099"
```

Label values are `&'static str` in the source, which is the privacy boundary and
not a convention: message text, sender ids and group names are never static
strings, so none of them can reach a counter. `docs/monitoring.md` has the metric
list, the three choices of listen address, the scrape config and the queries.

## Trying models

`deploy/model-try.sh` fetches candidates and proves each one loads, one at a
time, outside systemd. That last part is the point: the service runs
llama-server with `Restart=always`, so a model that downloads 20 GB and then
exits on an architecture the build does not know looks exactly like one that is
still downloading, forever.

```sh
deploy/model-try.sh --list          # candidates, sizes, active params, what is cached
deploy/model-try.sh --probe         # which repos exist, no bytes transferred
deploy/model-try.sh --files REPO    # the GGUF file names inside one, with sizes
deploy/model-try.sh --new 14        # decensored GGUF repos published in a fortnight
deploy/model-try.sh --bench         # fetch, load, and measure the core set
deploy/model-try.sh --all --bench   # every candidate, which is a lot of GB
deploy/model-try.sh --only lfm      # one family, by substring
```

**What decides whether a model runs is active parameters.** A few CPU cores with
no GPU put dense models over about 4B into one or two tokens a second, which is
unusable for chat whatever the file size says. The file only has to fit in RAM,
and that is the looser of the two limits. So the way to a bigger model on a CPU
is a mixture of experts with a small active count: a
1.5B-active 8B model decodes like a 1.5B and answers like an 8B. The list is
sorted by download size but annotated with active parameters, and it spans
Qwen, Gemma, Granite, Liquid, Ling, Phi, MiniCPM, Nanbeige and gpt-oss, because
Qwen was the family we happened to start with and not the only one that fits.

**Check the chat template before fetching a hybrid reasoner.** Nothing in the
bench reports it, and it disqualified the fastest model in the list. LFM2.5-8B-A1B
decodes quickly and is unusable for chat: its template defines no
`enable_thinking`, so the `[llm] enable_thinking = false` setting is silently
ignored, the model thinks past 500 tokens and the reply is empty. One line says
whether a model can be quietened:

```sh
curl -s https://huggingface.co/BASE_MODEL/raw/main/chat_template.jinja | grep -c enable_thinking
```

The candidates are split into a core set, which is what a plain run fetches, and
extras behind `--all` or `--only`. A few models are listed with their reason for
being excluded instead, Qwen4-35B-A3B among them: it is newer than 3.6 with the
same 3B active, but even IQ4_XS is 31.7 GB, too large for a 32 GB machine.

**On a slow link, fetch it yourself.** llama.cpp's `-hf` has restarted a 20 GB
download from zero often enough to matter, so get the file name from `--files`,
pull it with something that resumes, and hand the path over:

```sh
curl -L -C - -o model.gguf https://huggingface.co/OWNER/REPO/resolve/main/NAME.gguf
deploy/setup.sh model /path/to/model.gguf
```

The unit takes `-m` for a path and `-hf` for a repo spec, decided by
`setup.sh`, so a file fetched on a fast network elsewhere is usable without
re-downloading. `model-try.sh --add /path/to.gguf` load-tests one the same way.

## Tests

```sh
cargo test --workspace      # 115 tests
cargo clippy --workspace --all-targets
cargo fmt --all --check
```

`.github/workflows/ci.yml` runs those three on every push and pull request, plus
`chaishire --check` against the shipped `chaishire.example.toml`, `shellcheck` and
`bash -n` over `deploy/*.sh` and a byte-compile of `deploy/*.py`. The config check
is there because four config edits in one evening became crash loops, and the
shipped example was itself broken once; parsing it in CI is the cheapest test in
the repo.

`tests/plumbing.rs` runs the real transports against fakes: a unix-socket server
speaking signal-cli's JSON-RPC and a TCP server speaking the OpenAI chat API. It
covers the Note-to-Self round trip (including a stripped `<think>` block), a
stranger's DM producing no traffic at all, `/usage` answering without costing a
generation, `/summarize` handing a seeded log to the model with names substituted,
a group that answers only when mentioned, `allow_groups = ["*"]` admitting a
group that was never listed while an empty list still admits none, and `/forget
me` scrubbing a seeded log and writing the exclusion through to disk. All of it
runs against a sealed store, because the test config generates a key: the
plaintext fallback is the path that is not covered.

The card reader is tested against the shapes that exist in the wild: a V2 card in
a PNG text chunk, `ccv3` winning over `chara` when both are there, V1 fields at
the top level, a raw JSON card, a nickname overriding the name, and four kinds of
rubbish each refused with a reason. A plumbing test then proves the whole path:
the assembled system turn, the card's examples arriving as real turns, and a
keyed lore entry turning up after the conversation rather than in front of it.

The crypto is tested for the things that matter rather than for round tripping:
a record does not open with another key, in another day, in another kind of file,
or with one bit flipped; a torn tail ends a read while an edited record is counted
rather than skipped; a key file that anybody can read is refused instead of used;
and nothing readable appears in the bytes on disk.

The rest is unit tested where the cost of being wrong is silence: envelope shapes
signal-cli actually emits (including `sourceNumber: null`, which dropped every
message until it was fixed), mentions inside quotes, the chunked HTTP decoder
against multibyte boundaries and malformed framing, civil-date arithmetic and
window parsing, log retention and file permissions, and every command's rendering.

Verified against the real thing as of 2026-12-06: signal-cli delivery, a real
model, real Signal messages in a group and a DM. What is still unverified is
SearXNG, so `/news` and `/fact-check` have never run against a live instance.

## Where it goes next

Six things a change here is not allowed to break, which is the short version of
the plan. A helper and not an assistant: it answers when named and stays quiet
otherwise. Inference stays local, because four cores and no GPU is what the voice
and the length limits are tuned around. One-to-one messages do not reach the
disk. Nothing the bot writes down is in the clear. Nothing identifying leaves in
telemetry, enforced by static label values rather than by care. And one
personality, assembled once at startup, since a prompt that moves per message is
the most expensive thing a feature can do on this hardware.

What is actually next is measurement rather than code. Iteration 1's remaining
steps, each with its done-condition, are in
[docs/iterations.md](docs/iterations.md): choose the chat model, measure the
character's cost, finish the monitoring loop, settle vision, decide personas in
replies, and close four small carried-over items. The same file sets out iteration
2, which tries several minimalist models together: routing per job and per request,
splitting a request between models, coding through figorch, and a second machine.

## Licence

Mozilla Public License 2.0, in `LICENSE`. File-level copyleft: changes to these
files stay open, and the bot can sit next to code under other terms without
pulling them in.
