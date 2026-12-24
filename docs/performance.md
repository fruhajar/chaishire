# Ordinary chat performance pass

## Plan

1. Compare short, long cold and shared-prefix requests on an isolated loopback llama-server using the local GGUF, fixed output length and synthetic text. Record decode, prompt reuse, wall time and clock samples. Compare checkpoint settings only on the disposable server. Never feed production history into the benchmark.
2. Reduce the initial wait to at most one second per batch, shorten the post-typing hold, and preserve active typing, branch boundaries and withdrawal checks. Simplify the ordinary request path without weakening prompt budgets or speaker isolation.
3. Keep the second generation for concrete repetition evidence, not merely a conversation getting longer. Test quality-sensitive exceptions. Review history ranking for safe reductions in work.
4. Check the workspace, formatting and regression tests. Record results and separate measured backend throughput from application delays. Do not change the live service or relax the single-slot privacy policy.

## Targets

Aim for 12 generated tokens/s, 70% shared-prefix hits where supported, under 15 seconds for a warm basic reply and one generation on the common path. These are goals, not release claims. Preserve revocation, per-room isolation and reply attribution. No new dependencies.

## Results — 2026-12-24

December 23 journal sample: 40 morning chat requests had 78% aggregate prompt reuse and median 17.05 generated tokens/s. Ten evening requests had no reuse and median 6.4 tokens/s. Median prompt size actually fell from 1,394 to 1,340. No editor calls were logged in the slower sample. These were different conversations, not a controlled comparison.

### Isolated backend experiment

Intel i7-10510U, local Huihui-Qwen3.5-2B-abliterated Q4_K_M, llama-cpp 1.2.0-1 after the December 24 upgrade. Separate, fresh loopback process per configuration, four threads, one slot, 8,192 context. No Signal messages, model downloads or live service changes. One run per row; the two follow-ups differed only in the user turn. Wall times include HTTP but not Signal or bot processing.

| Checkpoints | Input | Cached / total | Wall s | Decode tok/s | Mean MHz |
|---:|---|---:|---:|---:|---:|
| 0 | Short | 0 / 45 | 2.95 | 14.81 | 1890 |
| 0 | Cold | 0 / 1260 | 22.25 | 16.04 | 1817 |
| 0 | Follow-up 1 | 0 / 1260 | 20.20 | 15.65 | 1698 |
| 0 | Follow-up 2 | 0 / 1260 | 20.24 | 15.91 | 1737 |
| 4 | Short | 0 / 45 | 2.45 | 17.09 | 2175 |
| 4 | Cold | 0 / 1260 | 20.55 | 15.52 | 1746 |
| 4 | Follow-up 1 | 1240 / 1260 | 2.38 | 15.87 | 1925 |
| 4 | Follow-up 2 | 1240 / 1260 | 2.35 | 16.02 | 1691 |

**Decision:** caching explains the repeated prefill cost, not the historical drop in decode speed. The 6.4 tok/s rate did not reproduce on this build. The long synthetic prefix is an intentionally favorable case, not an estimate of real room reuse. The shipped service still disables context checkpoints. Do not retain extra snapshots of private conversations to chase this number.

### Reproduction

Use a disposable server, never the running bot's slot. Start it with the arguments in `deploy/llama-server.service`, substituting `-m` and a local model path, port 19785, and the checkpoint count under test. Stop it between runs. For each row POST to `/v1/chat/completions` with model `local`, slot `id_slot: 0`, `n_cache_reuse: 0`, `temperature: 0`, `max_tokens: 32`, `ignore_eos: true`, `chat_template_kwargs.enable_thinking: false`. Set `cache_prompt` false for short and cold, true thereafter. System text: `Use this synthetic background. ` plus `A grey afternoon, a wet pavement, a bus that does not come. ` repeated once for short and 82 times otherwise. User text: `short`, `cold`, `warm` or `repeat` followed by ` Write a long story about rain.` Measure elapsed time and read `usage.prompt_tokens`, `timings.cache_n`, and `timings.predicted_per_second`. `deploy/bench.py` supplies the clock sampler.

Run the stricter room-boundary test on a fresh synthetic server:

```sh
cargo test --locked --lib scoped_prefix_reuse_on_llama_server -- --ignored --nocapture
```

Four checkpoints, both default spacing and `--checkpoint-min-step 0`, **failed** the expected increase in private in-thread reuse: 299 tokens reused on both the first and second 433-token requests. Switch, reset, task and transient boundaries also showed 299; cache-off showed zero. That does not demonstrate a cross-room leak, nor does it prove snapshot disposal. A third run adding `--ubatch-size 128` also failed: 299 first, 301 same, 301 on switch and reset. Do not weaken the assertion.

## Application changes and remaining checks

- A single one-second deadline per batch, not a rolling four-second wait. Hold a finished draft one second after typing stops instead of ten. A follow-up can still revise an unsent draft.
- Borrow contiguous turn history, move the message array into the request, and skip history tokenization entirely when history is disabled. Preserve exact prompt sizing and quote fallback. Maintain ranking totals on insert, conflict and reset; subtract later records for out-of-order queries.
- Skip the editor for fresh, substantive quoted exchanges. Keep checks for echoes, repeated passages, terse exchanges and inline tags. This can miss paraphrases with no lexical overlap; compare quality before release.
- Backend log lines separate prefill, decode and wall time where supported. Wall time can include budgeting, slot cleanup and retries. `prepared reply` excludes batching and delivery. Compare both with observed send latency rather than adding overlapping intervals.
- Before rollout, compare short greetings, ordinary group questions, quotes and follow-ups with short and long histories under the same load. Check attribution and repetitions, and report warm and cold latency separately. Synthetic speed is not an end-to-end production result.

## Verification

`cargo test --workspace --locked`: 223 passed and 5 opt-in tests skipped. Separately, the opt-in scoped cache probe failed on all three experimental configurations above. Workspace Clippy with warnings denied, formatting and `git diff --check` passed. No service changes were applied.
