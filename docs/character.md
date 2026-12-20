# The character

Chaishire has one personality for the whole run. There is no switching, no
per-chat choice and no command to change it, and that is a design decision
rather than a missing feature: it is what lets the system turn be assembled once
at startup and stay byte-identical for every message afterwards.

That matters more here than it would elsewhere. On four cores with no GPU,
prefill runs three to five times the cost of decode, and llama.cpp's
exact prefix caching only helps while the front of the prompt does not change.
`--cache-reuse 0` separately disables shifted chunk matching. A
personality that moves is the most expensive thing a feature can do to this bot.

## Using a card

```toml
[character]
card = "$HOME/.config/chaishire/character.card"
```

Or, which also sets the Signal profile:

```sh
deploy/setup.sh character ~/dinah.card
```

That copies the card next to the config, points `character.card` at the copy,
checks that it loads, restarts the service, and runs `chaishire
--apply-character` to set the account's profile picture from the card art. If
the card does not load, the config is put back from the backup it took first.

To make or check one, `deploy/card.py` builds a card PNG from a V2 JSON card and
a portrait, prints what each part costs, and lints for the mechanical half of the
traps below:

```sh
python3 deploy/card.py build mine.json portrait.png mine.card
python3 deploy/card.py show mine.card
python3 deploy/card.py lint mine.card
```

An installed card can be its own portrait when only the text changes: its old
card chunk is dropped, so the new one is the only one the bot can read.

A card that exists and will not parse is a startup error, not a warning: a bot
quietly running the wrong personality is worse than one that refuses to start. A
path that is named but has no file yet is not an error, because that is how a
card can be sent to the bot before one exists.

## Sending one over Signal

Attach the card to a `/character` message. The command is required rather than
guessed from the file name, because a bot that swaps its own personality because
somebody sent it a picture is not a bot anybody should run. A card PNG is a
picture, so this is caught before the vision path and the portrait is installed
rather than described.

Who may do it:

- **Note to Self**, always. That is the account talking to itself, which means
  somebody who already has the account.
- **A direct message from an id in `character.owners`**, by number or UUID.
- **Never a group**, whatever `allow_groups` says. One personality for the whole
  run means this is not a per-room decision, and a group is a room the bot was
  added to rather than a list of people it trusts. There is no wildcard.

The card is validated before anything is written, saved 0600 through a temp file
and a rename to the path the config already names, and signal-cli's downloaded
copy is deleted. The reply says what was installed and **what it will cost**,
counted by `/tokenize` on the server that will prefill it, which is the one
moment somebody is in a position to decide it is too much.

Then, under systemd, the bot exits and `Restart=always` brings it back wearing
the new card. That is deliberate rather than clever: the system turn is
assembled at startup precisely so it cannot move afterwards, so starting again
is the honest way to apply a new one. Run outside systemd it says to restart it
instead, rather than exiting and not coming back.

`--apply-character` is still what sets the profile picture, and it is still a
separate command, because changing the account's public face is not something a
message from a chat should do silently.

## Where each field goes

| Card field | Where it ends up |
|---|---|
| `name`, or `nickname` if present | `{{char}}`, `/introduce`, `/status` |
| `description` | the system turn, after the main prompt |
| `personality` | the system turn, as `NAME's personality: ...` |
| `scenario` | the system turn, as `Scenario: ...` |
| `system_prompt` | the main prompt, with `{{original}}` standing for `llm.system` |
| `mes_example` | split on `<START>` into the demonstration turns, replacing `[[llm.examples]]` |
| `character_book` | sent after the conversation, keyword-matched, budgeted by `lore_chars` |
| `post_history_instructions` | sent after the conversation, last |
| `first_mes` | read and ignored: a bot that is summoned has nothing to greet |
| the PNG itself | the Signal profile picture, via `--apply-character` |

The Signal **profile name is never touched**. The account has a name somebody
chose, and a card is about a voice rather than about who owns the number. Only
the picture is taken from it, and only when asked.

The order inside the system turn follows SillyTavern's, which is also what
crawly does, so a card written for either behaves the same way here.

## Why the lorebook goes at the end

Everything else about the prompt is fixed at startup. Lorebook entries are not:
they depend on what the message says. Putting them in front would mean the
system turn differs per message and every cached token after it is thrown away.

So they are sent at the very end, together with
`post_history_instructions`, in front of the live message and inside the same
turn. The expensive, stable part of the prompt stays cached; only the last turn
is re-read.

SillyTavern puts post-history in a second system message, and llama.cpp will
send one, but **the model's chat template is what decides**: Qwen3.5's raises
`System message must be at the beginning` and every reply comes back as a 500.
So the tail goes inside the last user turn behind a `[Context for your reply,
not something they said]` label, with the message itself last so a small model
answers the person rather than the notes. The position is what the cache cares
about, and it is unchanged.

That is also the argument for keeping lore in the book rather than in the
description. A 400-token description is paid on every message forever. Four
hundred tokens of lore spread over keyed entries is paid only when somebody
mentions the thing.

## In a group, say who is talking

The bot labels every group message with its sender before the model sees it,
`Petra: do the trams run late?`, and renders other people's `@mentions` as
names instead of deleting them. Both of those are recent, and both came from
reading actual replies rather than from reasoning about prompts.

What it looked like without them: in a room where several people were talking in
character, the bot answered **as one of them**. Not incoherently, fluently, in
the first person, continuing somebody else's part. The cause was mundane. Signal
sends a mention as a `U+FFFC` placeholder plus a list of ids, chaishire deleted
every placeholder, so `@Jerry, you came to confront me and then didn't` arrived
as `, you came to confront me and then didn't`, with no speaker label anywhere in
the prompt. A model handed that has no way to know it is a third party, and the
most likely continuation is to be Jerry.

If you write a card for a group, say the same thing in its system prompt: several
people talk here, every message starts with who wrote it, none of them are you,
reply as yourself only and never continue somebody else's part. It is the one
instruction a multi-party room needs and a one-to-one chat never does.

## A guide, not a script

The description is read as instructions for *this* reply, so a list of traits
becomes a checklist to satisfy every time: the character arrives in every
message and the answer arrives in none. Four moves fix that, and they are worth
more than any amount of trimming.

**Give dispositions a condition.** "You tease people" fires on every turn.
"When somebody is being sentimental at you, you deflect with one dry line" fires
when somebody is being sentimental. A disposition with no trigger is an
instruction.

**Say that most replies are plain.** Nothing else stops a small model from
garnishing. One sentence in the description and one in the system prompt: most
replies are just the answer, with none of the character showing, and the
character is in how little is said rather than in decoration.

**Show the voice, do not describe it.** `mes_example` is imitated far more
reliably than an adjective is followed, and it sits in the cached prefix, so it
is the cheapest part of the card per message. Make the first example a
completely plain factual answer with no character in it at all: that is the
common case, and it needs demonstrating more than the flourishes do.

**Keep the personality field to a line.** It renders as "NAME's personality:
..." immediately after the description, which makes it a second list in the same
breath. One short line of register, or nothing.

That costs tokens: conditional dispositions are longer than adjectives, and
Dinah's paid fields went from 194 to 270 doing this. The trade is worth it,
because 194 tokens recited into every reply is worse than 270 that mostly sit
quiet.

## Seven traps a small model walks into

All seven came out of live messages or a review of a live card, not out of a test.

**Write the card the way you want the replies written.** A model copies the
register of the text that describes it, so a card full of long clauses and
abstract phrasing comes back as long broken clauses. Short, complete, plain
sentences in the card produce short, plain sentences in the chat.

**And do not ask a 2B to be mysterious.** "Speaks in riddles", "answers
sideways", "non-answers": at this size those do not produce mystery, they
produce sentences that nearly parse. If the character needs an edge, put it in
behaviour the model can actually execute, like teasing or brevity or refusing to
explain a joke, and let the system prompt say plainly that being clear matters
more than being mysterious.

**Nothing quotable belongs in the paid fields.** A distinctive line in
`description` is read by a 2B as something to say, and it will say it, in reply
after reply. An appearance detail, a catchphrase, a signature quote: each one
came back as recitation until it was taken out. Three rounds of this on one card
before the pattern was obvious, so take it as a rule: the description says how
the character behaves, in plain declarative sentences, and contains no line
anybody would want to repeat.

Where a signature line can live instead: a `character_book` entry keyed on the
words that would make it apt, so it is in the prompt only in the conversation it
fits; or `mes_example`, where it is shown once as something already said rather
than offered as material. Two sentences in the system prompt help as well, and
cost almost nothing: do not describe your own appearance unless asked, and do not
quote yourself or reuse set phrases.

**Do not let the same character be described twice.** If the card has a
`description` and its `system_prompt` keeps `{{original}}`, then the configured
`[llm] system` prompt is prepended as well. If that prompt also describes a
character, the model is handed two descriptions of the same one, and a 2B starts
reciting its own appearance at people unprompted. A card that carries the whole
character should leave `{{original}}` out; a card that carries only a voice, over
a configured prompt that holds the rules, should keep it.

**The examples must not be about anything.** `mes_example` goes into the prompt
as real user and assistant turns, sitting immediately before the conversation,
and a small model cannot tell a demonstration from something said five minutes
ago. An example about a tram and an example about a bridge produced replies
about trams and bridges for days, to messages about neither, and two completely
different models produced the same ones, which is how the examples were finally
identified as the source rather than the weights. Demonstrate the shape and
never the subject: being asked who you are, being thanked, being asked to check
something, being asked something you do not know. A card's examples replace
`[llm] examples` entirely when it has any, so this is the only set that matters.

**One name.** A V3 `nickname` replaces `{{char}}` everywhere, which is what the
spec says it should do. A card named Dinah with the nickname Cheshire therefore
told the model "You are Cheshire" in the system turn while its own description
said "You are a cat called Dinah": two names for one self, in the cached prefix,
on every message. Leave `nickname` empty and let the description mention the
other name once.

**The lorebook holds attitudes, not plot, on whole-word keys.** Keys match as
whole words or phrases, so `node` no longer fires on "nodes" or "anode". That
helps, but a key that is an ordinary word still fires in ordinary talk: `kittens`
brought the character's own death into a chat about cats, and in a group
that roleplays the source game, `madness` and `sanity` are always being said, so
the one quotable line keyed on them was recited. Keep entries to how the
character feels about something ("you are fond of Grimm and pretend you are
not"), not what happened in the story, and key them on names and phrases rather
than common words. An entry that only makes sense to someone who has played the
game will pull the model into the game.

**Write the card in the second person, including the lorebook.** Cards are
conventionally third person, `{{char}} is a cat who...`, and a large model knows
that is self-description. A small one reads a third-person paragraph as being
about somebody else and starts answering *as the person it is talking to*. "You
are a cat who..." removes the ambiguity, and a flat line in the system prompt
helps too: `Whoever is writing to you is someone else, never you.` The shipped
default prompt now carries that line.

## Catchphrases, now and then

A signature line in the description is recited in every reply; that is the
first trap below, and three rounds of live messages proved it. But a character
without its lines is flatter than it should be. So a card can carry them apart
from everything that is sent with every message, in its own extension:

```json
"extensions": { "chaishire": { "catchphrases": ["Meow.", "Mrrp."] } }
```

A noise or an exclamation works best: a cat's meow, a character's laugh. If
the description also tells the character to make the noise, take it out of the
description, or it is said in every reply regardless of the gap.

Other front ends ignore the namespace, so the card stays portable. Chaishire
offers one in the live turn when a thread has gone `catchphrase_gap` replies
without one, and then only with `catchphrase_chance`, taking them in turn. The
offer is permission, not an order: *if it fits naturally, you may use this once;
if not, leave it out.* A phrase the model uses on its own counts as a use, so
the gap restarts either way. With the defaults (5 and 0.35) that is an offer
about one reply in eight, and fewer uses than that, because the model declines
the ones that do not fit.

Because the offer rides in the live turn, it never touches the cached prefix.
`deploy/card.py lint` warns when a catchphrase also appears in a field that is
sent with every message, since there it would be recited anyway.
`chai_catchphrase_offers_total` and `chai_catchphrase_uses_total` say how it is
going.

## What is supported

Every Tavern format in use:

- **V1**, fields at the top level, including the older Pygmalion names
  (`char_name`, `char_persona`, `world_scenario`, `char_greeting`,
  `example_dialogue`, which has no `<START>` and is read as one block).
- **V2**, fields under `data`, as a `chara` chunk in a PNG or as JSON.
- **V3**, as a `ccv3` chunk in a PNG (preferred over `chara` when both are
  there), as JSON, or as a **CHARX** archive, whose `card.json` is read and whose
  icon asset becomes the profile picture under `--apply-character`. The zip
  reader and its deflate decoder are this repository's own, bounds-checked and
  capped at the card size limit, because a card is a file somebody sent.

Lorebook entries match **whole words** unless an entry sets
`match_whole_words: false`, with `secondary_keys` under `selective` and all four
of SillyTavern's selective logics, `case_sensitive`, `constant`,
`insertion_order`, the array and the uid-keyed object form, and SillyTavern's
camelCase export names. The V3 decorators `@@activate` and `@@dont_activate`
are honoured, and every other decorator is stripped so it never reaches the
model. SillyTavern's character note (`extensions.depth_prompt`) rides with the
post-history instructions in the live turn.

V3 macros: `{{random}}`, `{{pick}}` and `{{roll}}` are resolved **once**, when
the card is read, from a seed taken from the character's name. A chat front end
resolves them per message; here that would make the system turn differ every
time and discard the cached prefix, so the card's choice is made once and kept,
and the same card makes the same choice after a restart. `{{// comments}}`,
`{{comment:}}` and `{{hidden_key:}}` are removed and `{{reverse:}}` is applied.

Not supported: regex lorebook entries, which are skipped and counted in
`--check` rather than silently never matching; insertion at a depth other than
the live turn; entry probabilities; assets beyond the icon; greetings, since the
bot never speaks first.

`{{user}}` is substituted with `character.user_label`, not with whoever is
talking, for the same cache reason. The default reads "the person you are
talking to".

## Cost

A card costs what its fields cost, and the sizes are worth knowing before
writing one. `description` plus `personality` plus `scenario` are paid on every
single message. The examples are paid too, but they sit in the cached prefix, so
they are paid once per conversation rather than once per message.

`llama-server`'s `/tokenize` is how to measure it rather than guess. It is a
POST, and it does not exist on every build:

```sh
curl -s http://127.0.0.1:8080/tokenize -H 'content-type: application/json' \
  -d '{"content": "...the text..."}' | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["tokens"]))'
```

If that 404s, the endpoint is not there: an older build, a proxy in front, or
llama.cpp in router mode, which forwards `/v1/...` to a child server and nothing
else. `curl -s http://127.0.0.1:8080/props` is the quick way to tell whether you
are talking to a plain llama-server at all. `/status` reports `token counts
exact` or `estimated, no /tokenize`.

Either way nothing breaks: the persona builder falls back to a character
estimate and says so once in the journal, and the sizes it reports become
approximate.

**The measurement that always works** is the model's own report. Every request
now prints one line:

```
[chai] chat: 412 prompt + 38 completion tok, 12.5 tok/s
```

Send one message with the card loaded and that `prompt` number is the real fixed
cost, tokenizer endpoint or not.

As a rule of thumb for this hardware, 400 tokens of fixed character is
comfortable, 1000 is noticeable on every reply, and anything beyond that belongs
in the lorebook.

## Putting the profile name back

Nothing takes the Signal profile name from a card, but an earlier version did.
To set it back:

```sh
chaishire --set-name Chaishire --config ~/.config/chaishire/chaishire.toml
```

It goes through the running daemon on purpose. `signal-cli updateProfile` from a
second process while the daemon holds the account lock is the one mistake that
needs a relink to undo.
