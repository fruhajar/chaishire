# Personas

Chaishire can collect what somebody has written in a group into an encrypted
database under their tag, compact that into a short note about how they write,
and keep the note current as they keep writing. This document is what the
feature commits to, because the decision to switch it on is about the people in
that group and not about configuration.

Off by default. `persona.enabled = false` ships that way on purpose, and
`in_replies = false` on top of it: with personas enabled the bot collects and
analyses, and sending a persona to the model with every reply is a second,
separate decision.

## What a persona is, and why that needs saying

The message log was justified narrowly: a bounded window of group messages, kept
so `/summarize` can look further back than the few turns in memory, holding what
a group already shares with itself, deleted after `retention_days`.

A persona is a different object. It is about a person rather than a conversation.
It is inferred rather than quoted. It outlives the retention window, because it
is derived from messages that are themselves deleted on schedule.

## Where the data lives

Three stores, all sealed with the database key, none of them readable without it.
`docs/encryption.md` has the threat model and where the key should live.

- **The message log**, `~/.local/state/chaishire/log`, one file per day, deleted
  after `store.retention_days`. This is what `/summarize` reads. It is not the
  persona source.
- **The analysis database**, `~/.local/state/chaishire/corpus`, one file per
  tag, where a tag is a person in a room. It holds a timestamp and the text of
  each of their own messages, under a file name that is a digest. Its retention
  is separate and longer, `persona.corpus_retention_days`, default 180 days,
  enforced on startup and once a day after that. This is the honest answer to
  "how long does the bot remember you", and it is a number somebody has to
  choose rather than a side effect of the log's.
- **The vault**, `~/.local/state/chaishire/personas`, one sealed persona and one
  sealed card per tag.

A tag is deliberately not a person. The same human in two groups is two tags
that never meet, because merging them is the step that turns a convenience into
surveillance.

Collection requires the log to be on. The exclusion list that `/forget me`
writes lives with the log, and collecting what cannot be checked against it
would make that promise a lie.

## What the code enforces

These are checks in the code, not intentions in a document. The point of listing
them is that each one is a place where the feature could have been more useful
and was deliberately made less so.

- **Group threads only.** `/persona` in a DM or Note to Self refuses. One-to-one
  messages do not reach the disk at all under the default `LogScope::Groups`, so
  there is nothing to compact even if the rule were dropped.
- **A person's own messages only.** What a room says about somebody is not
  evidence about them, and a profile assembled from other people's remarks is a
  worse object than a summary of how somebody writes. `persona::lines_for`
  filters to the subject's own lines before a single model call is made.
- **Not merged across groups, unless you say so.** One persona per person per
  room by default. What someone is like in one room is not evidence about
  another, and merging them is the step that turns a convenience into
  surveillance. `across_groups = true` does it anyway, which is a decision
  rather than a feature: see below.
- **Never shown to anybody else, including the room.** `/persona` is asked in
  the group, because that is where the persona is scoped, and the text comes back
  as a one-to-one message. The group sees that something was built and nothing of
  what it says. If that private message cannot be delivered, the text is not
  printed in the room as a fallback. There is no way to look at somebody else's.
- **The terms are printed on request, not as a gate.** `/persona terms` says what
  is kept, for how long, with what scope, and how to get out. Telling a room is
  deliberately the operator's job here and not something the bot does on its own:
  a bot that posts unprompted into every group it is in, because a config flag
  changed, is the wrong shape. `/persona refresh` builds on the first call.
- **`/forget me` is real.** It deletes every persona of that sender in every
  group, removes their messages from the log day files, and adds them to an
  exclusion list the log writer consults on every append. Not a flag on a row:
  the lines are gone, and nothing further is written. `/forget undo` resumes the
  collecting, and what was deleted stays deleted.
- **Nothing identifying in telemetry.** The only new series are
  `chai_personas` and `chai_persona_revisions_total`, both counts. Static label
  values are the mechanism, as everywhere else.
- **Nothing in the clear on disk.** Every record is sealed, and personas need the
  key: if there is no key there is no vault, rather than a profile of somebody
  written out in plain text.

## Shape

Three sizes, 2000, 1000 and 200 tokens, each compacted from the one above it
rather than from the log a second time: three independent passes over the same
material disagree with each other, and the 200 token one is the one that reaches
a prompt.

Sizes are counted by llama.cpp's `/tokenize`, so they are exact rather than
estimated from characters, and when that endpoint is missing the builder falls
back to a character estimate instead of failing. The builder asks, measures, asks again smaller, and
cuts on a sentence boundary if the model will not come down. The budget holds
either way, because 300 tokens where 200 was promised is 50 percent more prefill
on every reply.

Cards use the SillyTavern V2 shape, since crawly's `tavern.rs` already reads it.
A card carries the display name and the small persona as `description`, with
`personality` left empty. Both of those fields go into the system turn on every
single message under SillyTavern's prompt order, which crawly follows, so a card
carrying the 1000-token size would cost that much prefill per reply. The medium
one rides along in `creator_notes`, which no prompt builder reads: it is there
for a person looking at the card. The sender id and the group id are deliberately
absent: a card is a file somebody will move somewhere else. One is written beside
each persona on every build, because a persona on disk without its card means a
second step nobody remembers to take, and both file names are digests rather than
identifiers: a sender id arrives over the network and never becomes part of a
path.

## One identity across rooms

The identity is already there: Signal's sender id is the same person in every
group, which is why `/forget me` reaches all of them in one message. What the
default refuses is *merging what they said*.

`across_groups = true` changes that. A person then has one persona, built from
their own messages in every group the bot is in, merged by time rather than
concatenated, and the same note is used in every room. On disk it is filed under
a single sentinel room, so `--personas` shows it as "across 3 room(s)" instead of
a room digest, and the analysis database still keeps one file per person per room
underneath, which is what keeps retention and deletion unchanged.

**The group notice changes with it**, automatically. With the default it says the
note is built from this group only and never across groups. With
`across_groups = true` it says it follows you between rooms. A room that is told
the first thing and then merged with another was lied to, and the text is not
something a model rewrites, so the two cannot drift apart.

What this buys: a regular who talks in three groups gets one note that is three
times as well informed. What it costs: the separation that made the feature
defensible in the first place. Worth deciding once, out loud, rather than
drifting into.

## Staying current

A persona is revised, not rebuilt. The long size is rewritten from itself plus
whatever has been said since, and the two smaller ones come down from the
revision. A persona rebuilt from scratch every week reads like a different person
every week, and the revision is also the cheaper call.

`refresh_days` decides when one is due, default 7. With `auto_update = true`
revisions happen on the worker thread, but only once it has had nothing to do for
`idle_secs`, default five minutes: the thread that would do the revising is the
one that answers messages, so it waits for a gap rather than making one. One
revision per idle pass, and a message that arrives during one waits for it.

`/persona refresh` does the same thing on demand: it revises when a persona
exists and builds from scratch when it does not.

## Cost

A build is one model call per chunk read, plus three for the sizes. At the
prefill this laptop manages that is minutes, during which the single worker
answers nothing else. So a build only ever happens when someone asks for it with
`/persona refresh`, never on a timer, and never in the middle of a conversation.

With `in_replies = true` the small persona travels in the live turn, after the
history, next to the lorebook. It used to sit in the system turn, inside the
prefix llama.cpp caches, which sounds cheaper and is not: the prefix then belonged
to one speaker, so in a group where people talk in turn every change of speaker
re-evaluated the examples and the whole history behind the persona. In the live
turn it costs its own 150 to 200 tokens on every message and never invalidates
anything else. The per-request log line says `(N cached, M evaluated)`, which is
how to check that on a real group before leaving it on.

## Turning it on

```toml
[persona]
enabled = true
```

Then in the group, by whoever wants one, twice:

```
/persona refresh                 # prints the notice in the room, builds nothing
/persona refresh                 # builds, a few minutes, text sent privately
/persona                         # sends the short one, its size, when it was built
/persona correct I am not sarcastic, I just write like that
/forget me                       # deletes all of it, everywhere, and stops
```

After the first build, revisions happen by themselves while the bot is idle, and
`/persona refresh` revises rather than rebuilds.

The group sees `Built yours from 412 messages in 94s`, and the asker gets the
text. `/persona` in a one-to-one chat says to ask in the group instead, because a
persona belongs to a room and the bot would not know which one.

## How collection starts, and how to make it build

**Collection is automatic and passive.** It begins the moment
`persona.enabled = true` and the service restarts, with no command and no
announcement from the bot. Every message that arrives is filed under its
sender's tag if all of these hold: it is a group thread, it is not from the
bot's own device, it has text, it is not a slash command, the thread is logged
by `store.scope`, and that sender has not said `/forget me`. No model is
involved, so it keeps collecting while the backend is down.

**Building is not automatic.** In a chat the only trigger is the person
themselves running `/persona refresh`, which is the right rule there and useless
for getting started, since nothing exists until somebody thinks to ask.
`auto_update` only revises personas that already exist.

So there is an operator trigger, on the machine, with the key:

```sh
chaishire --build-personas      # everybody the database has enough of
chaishire --personas            # what came out
chaishire --export-cards ~/cards
```

It builds for anybody with at least `min_messages` lines and revises anybody who
already has a persona and has said something since, skipping the rest. One
person per room, or one per person when `across_groups` is on. Each build is
several model calls over months of messages, so it is minutes per person, and
the bot answers nothing while the model is busy with it.

What it does not change: nobody ever sees anybody else's persona over Signal.
Building from data the operator already holds and showing it to a third party
are different acts, and only the first one is what this does.

## Reading them, as the person who runs the bot

Nobody can see anybody else's over Signal. That is enforced in code and not by
convention: `/persona` only ever answers about the asker, and the text comes back
as a one-to-one message. There is no command, no argument and no code path that
renders somebody else's.

Reading them therefore takes the machine and the key:

```sh
chaishire --personas               # every persona: sizes, dates, corrections, the short text
chaishire --export-cards ~/cards   # the V2 cards, in the clear, one file each
```

`--personas` prints the rooms as digests rather than group ids, lists them
stalest first (the order the idle pass will revise them in), and ends with how
many tags the analysis database holds, which is how to see who has been collected
but not yet compacted.

**With the key sealed to the TPM**, a command run from a shell cannot decrypt
anything, because a systemd credential only exists inside the unit's
environment. Either borrow it:

```sh
systemd-run --user --pipe -p LoadCredentialEncrypted=chai-db-key:$HOME/.config/chaishire/chai-db-key.cred \
  $HOME/.local/bin/chaishire --personas --config $HOME/.config/chaishire/chaishire.toml
```

or hand the key over for one command:

```sh
CHAI_DB_KEY=$(systemd-creds decrypt --name=chai-db-key $HOME/.config/chaishire/chai-db-key.cred -) \
  chaishire --personas
```

The first is better: the second puts the key in an environment variable, where
anything running as this user can read it out of `/proc` for as long as the
command lasts.

## Turning it off, and deleting everything

```toml
[persona]
enabled = false
```

That stops the collection and the analysis. It does not delete what is already
on disk, so:

```
rm -rf ~/.local/state/chaishire/personas ~/.local/state/chaishire/corpus
```

Cards are sealed like everything else. To get one out for crawly, or for
anything that reads SillyTavern V2:

```
deploy/setup.sh cards ~/chaishire-cards     # or chaishire --export-cards DIR
```

That writes them in the clear, which is why it is a command somebody runs rather
than files left lying beside the sealed ones.

A person who wants out does not need the laptop. `/forget me`, in any thread,
does all of it for them.
