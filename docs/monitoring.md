# Watching it from another machine

Chaishire runs on a four-core laptop. The useful
questions about it are not "is the process up", which systemd already answers,
but "how many tokens did a day of chatter cost", "is the queue filling", "how
far has decode speed drifted since the model swap" and "how much of what arrives
is being declined, and by which rule". The bot answers those itself, in
Prometheus text format, on a port it does not open unless told to.

## Turning it on

```toml
[metrics]
listen = "127.0.0.1:9099"
```

Then `chaishire --check` prints the address back, and startup logs
`metrics on http://127.0.0.1:9099/metrics`. `/healthz` answers `ok` for a
liveness probe. Nothing else is served, and anything that is not a GET of those
two paths gets a 404 or a 405.

Three choices of address, in increasing order of exposure:

| `listen` | Who can reach it |
|---|---|
| `127.0.0.1:9099` | the laptop only, so a scraper needs `ssh -L 9099:127.0.0.1:9099 HOST` |
| `100.x.y.z:9099` | that tailnet only, from `tailscale ip -4` on the laptop |
| `0.0.0.0:9099` | every device on whatever wifi it has joined |

A private-network address avoids binding on every interface. If the address
is unavailable at startup the bot logs the bind error and continues without
metrics. Check the endpoint itself, not just the service status.

## What it exposes, and what it cannot

| Metric | Answers |
|---|---|
| `chai_messages_total{outcome}` | messages counted by the accept rules, not confirmed deliveries |
| `chai_declined_total{rule}` | which accept rule is doing the declining |
| `chai_commands_total{command}` | which commands people actually use |
| `chai_replies_total{path}` | chat, command or character installation path; not a delivery receipt |
| `chai_llm_tokens_total{kind,direction}` | token usage: `prompt` sent, `cached` of those never evaluated, and `completion`. Prompt minus cached is the prefill actually paid |
| `chai_history_cuts_total` | times a thread's history was trimmed; trimming can shorten the next reusable prefix |
| `chai_catchphrase_offers_total`, `chai_catchphrase_uses_total` | how often the card's catchphrases are offered, and how often one is actually said |
| `chai_llm_seconds_total{kind}` | time spent waiting on the model |
| `chai_llm_tokens_per_second{kind}` | the decode rate the backend reported last |
| `chai_llm_requests_total{kind}` | recorded model calls, including primes, by kind |
| `chai_errors_total{stage}` | failures, by which backend failed |
| `chai_queue_waiting`, `chai_queue_dropped_total` | backlog and ordinary chat skipped under load |
| `chai_queue_overflow_total` | messages dropped before logging at the hard queue limit |
| `chai_personas`, `chai_persona_revisions_total` | stored profiles and revisions made while idle |
| `chai_staying_threads` | threads currently answering without being named |
| `chai_load1`, `chai_resident_bytes`, `chai_cpu_celsius` | the cheap host numbers |
| `chai_uptime_seconds` | time since the bot started |
| `chai_build_info{version}` | which build produced the rest |

Label values are `&'static str` in the source, and that is the privacy boundary
rather than a convention: message text, sender ids and group names are never
static strings, so none of them can reach a counter. A command label comes from
the `COMMANDS` table and not from what somebody typed, so a stray `/frobnicate`
counts as `unknown` instead of creating a series. Nothing here says who sent
anything, and that is what makes the endpoint safe to scrape onto a machine that
keeps it for a year.

`prompt` counts all input tokens, including `cached`. Do not add them together.
A missing cached series means the backend has not reported that split, not
necessarily that reuse is zero. `chai_llm_seconds_total` measures elapsed time
per recorded call, not per Signal reply. For chat it includes prompt budgeting,
server queueing and any slot cleanup. A cleanup prime can also be recorded
separately, so adding wall times across kinds can double-count it.

For host detail beyond those three gauges, run node_exporter. It is better at it
and this is not trying to compete.

## The backend's own numbers

The chat and optional vision services expose llama.cpp's `/metrics` on their
own ports. For each response with usage data the bot also logs token counts.
When available, `timings.cache_n` (or `usage.prompt_tokens_details.cached_tokens`)
gives the reused prefix and `timings.prompt_n` gives the evaluated input.

Read `prefill` and `decode` separately. A slow prefill with steady `tok/s` is
not a generation slowdown. Compare `wall` with the bot's `prepared reply`
time, which includes retrieval and any editor call but not initial batching
or the wait to send a draft. A prime is not proof of reuse. See the
[hybrid model experiment](performance.md) before changing cache settings.

```
curl -s http://127.0.0.1:8080/metrics | grep -v '^#'
curl -s http://127.0.0.1:8090/metrics | grep -v '^#'
```

Those stay bound to localhost, because exposing them means exposing the model's
completion endpoint next to them. Scrape them through the tunnel or read them
locally. `deploy/doctor.sh` checks how many llama.cpp series are present.

## Scraping from the workstation

```yaml
scrape_configs:
  - job_name: chaishire
    scrape_interval: 30s
    static_configs:
      - targets: ["HOST:9099"]
        labels: { host: chaishire }
```

A 30 second interval is plenty: the thing being measured answers a message every
few minutes at best, and a laptop has better uses for its cores.

Queries that answer the questions at the top:

```promql
# tokens per day, prompt and completion split
sum by (direction) (increase(chai_llm_tokens_total[24h]))

# average elapsed seconds per recorded model call, by kind
rate(chai_llm_seconds_total[1h]) / rate(chai_llm_requests_total[1h])

# decode rate as reported, which drops when two models share four cores
chai_llm_tokens_per_second

# fraction of chat prompt tokens reused, when the backend reports it
sum(increase(chai_llm_tokens_total{kind="chat",direction="cached"}[1h]))
  / sum(increase(chai_llm_tokens_total{kind="chat",direction="prompt"}[1h]))

# fraction accepted, not the fraction delivered
sum(rate(chai_messages_total{outcome="accepted"}[1h]))
  / sum(rate(chai_messages_total[1h]))

# the queue is the thing to alert on: dropped messages are lost questions
increase(chai_queue_dropped_total[1h]) > 0
increase(chai_queue_overflow_total[1h]) > 0
```

## Without Prometheus

The endpoint is plain text and the counters are cumulative, so two curls and a
subtraction answer most of it:

```
curl -s http://HOST:9099/metrics | grep -E 'chai_llm_tokens_total|chai_cpu_celsius'
```

That is also the quickest check that the feature is on at all, and it is what
`deploy/doctor.sh` now reports.
