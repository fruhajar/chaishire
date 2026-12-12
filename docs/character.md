# The character

Chaishire has one personality for the whole run. There is no switching, no
per-chat choice and no command to change it, and that is a design decision
rather than a missing feature: it is what lets the system turn be assembled once
at startup and stay byte-identical for every message afterwards.

That matters more here than it would elsewhere. On four cores with no GPU,
prefill runs three to five times the cost of decode, and llama.cpp's
`--cache-reuse` only helps while the front of the prompt does not change. A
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
--apply-character` to set the account's profile name and picture from the card.
If the card does not load, the config is put back from the backup it took first.

A card that will not parse is a startup error, not a warning. A bot quietly
running the wrong personality is worse than one that refuses to start.

## Where each field goes

| Card field | Where it ends up |
|---|---|
| `name`, or `nickname` if present | `{{char}}`, `/introduce`, the profile name |
| `description` | the system turn, after the main prompt |
| `personality` | the system turn, as `NAME's personality: ...` |
| `scenario` | the system turn, as `Scenario: ...` |
| `system_prompt` | the main prompt, with `{{original}}` standing for `llm.system` |
| `mes_example` | split on `<START>` into the demonstration turns, replacing `[[llm.examples]]` |
| `character_book` | sent after the conversation, keyword-matched, budgeted by `lore_chars` |
| `post_history_instructions` | sent after the conversation, last |
| `first_mes` | read and ignored: a bot that is summoned has nothing to greet |
| the PNG itself | the Signal profile picture, via `--apply-character` |

The order inside the system turn follows SillyTavern's, which is also what
crawly does, so a card written for either behaves the same way here.

## Why the lorebook goes at the end

Everything else about the prompt is fixed at startup. Lorebook entries are not:
they depend on what the message says. Putting them in front would mean the
system turn differs per message and every cached token after it is thrown away.

So they are sent as a second system message after the history and immediately
before the live question, together with `post_history_instructions`, which is
where the spec puts post-history anyway. The expensive, stable part of the prompt
stays cached; only the tail is re-read.

That is also the argument for keeping lore in the book rather than in the
description. A 400-token description is paid on every message forever. Four
hundred tokens of lore spread over keyed entries is paid only when somebody
mentions the thing.

## What is supported

Fields under `data` (V2, V3) or at the top level (V1). `ccv3` preferred over
`chara` in a PNG, and raw JSON files. The `{{char}}`, `{{user}}`, `{{original}}`
macros and the legacy `<BOT>`, `<USER>`, `<CHAR>`. `mes_example` split on
`<START>`. `character_book` entries by keyword, including `constant` entries,
`insertion_order`, and both the array and the uid-keyed object form.

What is not, deliberately:

- `{{random}}`, `{{pick}}`, `{{roll}}`. They would make the prompt differ per
  message, which is the one thing this design is built to avoid.
- Secondary keys, regex entries, V3 decorators, at-depth insertion. The prompt
  here has three slots, not a pipeline.
- Assets, alternate greetings, multilingual notes.

`{{user}}` is substituted with `character.user_label`, not with whoever is
talking, for the same cache reason. The default reads "the person you are
talking to".

## Cost

A card costs what its fields cost, and the sizes are worth knowing before
writing one. `description` plus `personality` plus `scenario` are paid on every
single message. The examples are paid too, but they sit in the cached prefix, so
they are paid once per conversation rather than once per message.

`llama-server`'s `/tokenize` is how to measure it rather than guess:

```sh
curl -s localhost:8080/tokenize -d '{"content": "...the text..."}' | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["tokens"]))'
```

As a rule of thumb for this hardware, 400 tokens of fixed character is
comfortable, 1000 is noticeable on every reply, and anything beyond that belongs
in the lorebook.
