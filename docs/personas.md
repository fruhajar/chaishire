# Personas

Chaishire can compact what somebody has written in a group into a short note
about how they write, and send that note with its replies to them. This document
is what the feature commits to, because the decision to switch it on is about
the people in that group and not about configuration.

Off by default. `persona.enabled = false` ships that way on purpose.

## What a persona is, and why that needs saying

The message log was justified narrowly: a bounded window of group messages, kept
so `/summarize` can look further back than the few turns in memory, holding what
a group already shares with itself, deleted after `retention_days`.

A persona is a different object. It is about a person rather than a conversation.
It is inferred rather than quoted. It outlives the retention window, because it
is derived from messages that are themselves deleted on schedule. And nobody
asked for it.

That is why the group is told. Not as a courtesy, and not in a README nobody in
the group will ever read: the bot says it in the room, once, before the first
persona in that room exists.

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
- **Never merged across groups.** One persona per person per room. What someone
  is like in one room is not evidence about another, and merging them is the step
  that turns a convenience into surveillance.
- **Never shown to anybody else, including the room.** `/persona` is asked in
  the group, because that is where the persona is scoped, and the text comes back
  as a one-to-one message. The group sees that something was built and nothing of
  what it says. If that private message cannot be delivered, the text is not
  printed in the room as a fallback. There is no way to look at somebody else's.
- **Announced before the first one.** The first `/persona refresh` in a room
  prints the notice and builds nothing. The second builds.
- **`/forget me` is real.** It deletes every persona of that sender in every
  group, removes their messages from the log day files, and adds them to an
  exclusion list the log writer consults on every append. Not a flag on a row:
  the lines are gone, and nothing further is written. `/forget undo` resumes the
  collecting, and what was deleted stays deleted.
- **Nothing identifying in telemetry.** The only new series is `chai_personas`,
  a count. Static label values are the mechanism, as everywhere else.

## Shape

Three sizes, 2000, 1000 and 200 tokens, each compacted from the one above it
rather than from the log a second time: three independent passes over the same
material disagree with each other, and the 200 token one is the one that reaches
a prompt.

Sizes are counted by llama.cpp's `/tokenize`, so they are exact rather than
estimated from characters. The builder asks, measures, asks again smaller, and
cuts on a sentence boundary if the model will not come down. The budget holds
either way, because 300 tokens where 200 was promised is 50 percent more prefill
on every reply.

Cards use the SillyTavern V2 shape, since crawly's `tavern.rs` already reads it.
A card carries the display name, the medium persona as `description` and the
small one as `personality`. The sender id and the group id are deliberately
absent: a card is a file somebody will move somewhere else. One is written beside
each persona on every build, because a persona on disk without its card means a
second step nobody remembers to take, and both file names are digests rather than
identifiers: a sender id arrives over the network and never becomes part of a
path.

## Cost

A build is one model call per chunk read, plus three for the sizes. At the
prefill this laptop manages that is minutes, during which the single worker
answers nothing else. So a build only ever happens when someone asks for it with
`/persona refresh`, never on a timer, and never in the middle of a conversation.

With `in_replies = true` the small persona is concatenated into the system turn,
in front of the examples, so it sits inside the prefix llama.cpp caches. It is
byte-stable between messages, because it is only the stored text. The honest
caveat: the cached prefix then belongs to one speaker rather than to the thread,
so a group where three people talk in turn rotates through three prefixes. That
is why `in_replies` is off until it has been measured on the metrics endpoint.

## Turning it on

```toml
[persona]
enabled = true
```

Then in the group, by whoever wants one, twice:

```
/persona refresh      # prints the notice in the room, builds nothing
/persona refresh      # builds, a few minutes, text sent to the asker privately
/persona              # sends the short one, its token count and when it was built
```

The group sees `Built yours from 412 messages in 94s`, and the asker gets the
text. `/persona` in a one-to-one chat says to ask in the group instead, because a
persona belongs to a room and the bot would not know which one.

## Turning it off, and deleting everything

```toml
[persona]
enabled = false
```

That stops the feature. It does not delete what is already on disk, so:

```
rm -rf ~/.local/state/chaishire/personas
```

A person who wants out does not need the laptop. `/forget me`, in any thread,
does all of it for them.
