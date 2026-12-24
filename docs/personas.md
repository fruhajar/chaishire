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
  pruned on startup and during idle maintenance. This limits source messages,
  not the lifetime of an already built profile.
- **The vault**, `~/.local/state/chaishire/personas`, one sealed persona and one
  sealed card per built tag. They can outlive both source windows.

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
  worse object than a summary of how somebody writes. The builder reads one
  sender and group from the analysis corpus, not the room transcript.
- **One persona per person per room.** What someone is like in one room is
  not evidence about another.
- **Never shown to anybody else, including the room.** `/persona` is asked in
  the group, because that is where the persona is scoped, and the text comes back
  as a one-to-one message. The group sees that something was built and nothing of
  what it says. If that private message cannot be delivered, the text is not
  printed in the room as a fallback. The operator with the key can read the vault.
- **No automatic notice.** `/persona terms` explains the scope and how to opt
  out. It does not show the configured retention periods. Tell every logged
  group about collection, retention and deletion before enabling it. An
  allowlist for replies does not restrict collection. A group the bot cannot
  answer in cannot use its commands there.
- **`/forget me`** asks the bot to remove the sender's log entries, corpus
  and profiles across rooms, including old merged profiles. It operates on
  stores the bot has open. The log holds the exclusion for future collection.
  `/forget undo` lifts that exclusion without recovering deleted messages.
  Neither command can remove copies already exported by an operator.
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

## Upgrading from a shared profile

`across_groups = true` is accepted for upgrades and treated as false. A merged
note can't be split back into attributable statements. It stays out of replies,
revisions and new builds. `/persona refresh` uses the group's own corpus and
display name. `/forget me` still reaches every room and legacy profile.

## Staying current

Idle maintenance revises rather than rebuilds. The long size is rewritten from itself plus
whatever has been said since, and the two smaller ones come down from the
revision. A persona rebuilt from scratch every week reads like a different person
every week, and the revision is also the cheaper call.

`refresh_days` decides when one is due, default 7. With `auto_update = true`
revisions happen on the worker thread, but only once it has had nothing to do for
`idle_secs`, default five minutes: the thread that would do the revising is the
one that answers messages, so it waits for a gap rather than making one. One
revision per idle pass, and a message that arrives during one waits for it.

`/persona refresh` **rebuilds** from this room's recent corpus, carrying
forward the subject's corrections. By default `window_days` is 30 and
`min_messages` is 20. The corpus retention, not the message log retention,
limits which source lines are available. `/persona correct <text>` revises an
existing profile without reading another window.

## Cost

A build reads up to `max_chunks` chunks, then generates the three sizes.
Retries can add model calls. The worker keeps other replies waiting during
an in-chat build. Idle maintenance only revises existing profiles.

With `in_replies = true`, the small profile, when available, goes in the
live user turn next to the lorebook. It takes context space on that request
without changing the system turn when the speaker changes. Check the
[reported cache hits](monitoring.md#the-backends-own-numbers) rather than
assuming the earlier turns were reused.

## Turning it on

```toml
[persona]
enabled = true
```

Restart the service after editing the config. In an allowed group, the person
who wants a profile can use these commands:

```
/persona terms                   # scope and how to opt out
/persona refresh                 # builds, a few minutes, text sent privately
/persona                         # sends the short one, its size, when it was built
/persona correct I am not sarcastic, I just write like that
/forget me                       # deletes all of it, everywhere, and stops
```

Use the usual mention or trigger before each command. A refresh needs enough
eligible messages; it does not require an earlier call to `/persona terms`.

The group sees `Built yours from 412 messages in 94s`, and the asker gets the
text. `/persona` in a one-to-one chat says to ask in the group instead, because a
persona belongs to a room and the bot would not know which one.

## How collection starts, and how to make it build

**Collection is automatic and passive.** It begins the moment
`persona.enabled = true` and the service restarts, with no command and no
announcement from the bot. Every message that arrives is filed under its
sender's tag if all of these hold: it is a group thread, it is not from the
bot's own device, it has text, it is not a slash command, the thread is logged
by `store.scope`, it is not disappearing, and that sender is not excluded.
Collecting these lines does not require the model.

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
person per room. Each build is
several model calls over the configured window. Do not share the chat slot
with a running bot: stop the bot for an offline build and restart it afterwards.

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

Restart the bot to apply the change. Disabling personas does not remove any
files. If deletion is intended, stop the bot, verify the configured `dir` and
`corpus_dir`, and remove those directories before restarting. This does not
remove the separate message log or any earlier exports.

If an export is needed, do it **before deletion**:

```
deploy/setup.sh cards ~/chaishire-cards     # or chaishire --export-cards DIR
```

That writes them in the clear, which is why it is a command somebody runs rather
than files left lying beside the sealed ones.

A participant can opt out with `/forget me` in a thread the bot answers.
