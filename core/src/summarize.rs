//! Map and reduce over a window too long for one context.
//!
//! Extracted from the bot so a second one can summarise without reimplementing
//! the chunking: the caller decides what a window is and how to name it, this
//! decides how many model calls that costs and in what order.

use crate::backend::Backend;
use crate::commands::{chunk_lines, part_prompt, reduce_prompt, summary_prompt};

pub struct Limits {
    /// Characters of transcript per model call, before the instruction around it.
    pub summary_chars: usize,
    /// Hard cap on parts. Past it the oldest are skipped, because the recent end
    /// of a window is the part worth reading and a summary that arrives two
    /// minutes late is not a summary.
    pub max_chunks: usize,
}

#[derive(Debug)]
pub struct Summary {
    pub text: String,
    /// 1 for a window that fitted in one call.
    pub parts: usize,
    /// Parts skipped at `max_chunks`, so the caller can admit it in the reply.
    pub dropped: usize,
    pub total_parts: usize,
}

/// `label` is what the window is called in the prompts, in the caller's own
/// words: "the last 12 hours" reads better to a model than a pair of timestamps.
pub fn run(
    backend: &dyn Backend,
    label: &str,
    lines: &[String],
    limits: &Limits,
) -> Result<Summary, String> {
    run_when(backend, label, lines, limits, || true)
}

pub fn run_when(
    backend: &dyn Backend,
    label: &str,
    lines: &[String],
    limits: &Limits,
    valid: impl Fn() -> bool,
) -> Result<Summary, String> {
    let task = |prompt: &str| {
        if !valid() {
            return Err("withdrawn".into());
        }
        let text = backend.task(prompt)?;
        valid()
            .then_some(text)
            .ok_or_else(|| "withdrawn".to_string())
    };
    // Headroom for the instruction wrapped around each chunk, which is charged
    // to the same context as the transcript.
    let budget = limits.summary_chars.saturating_sub(500).max(500);
    let chunks = chunk_lines(lines, budget);

    if chunks.len() <= 1 {
        let text = chunks.first().cloned().unwrap_or_default();
        return Ok(Summary {
            text: task(&summary_prompt(label, &text))?,
            parts: 1,
            dropped: 0,
            total_parts: 1,
        });
    }

    let total = chunks.len();
    let dropped = total.saturating_sub(limits.max_chunks);
    let kept: Vec<&String> = chunks.iter().skip(dropped).collect();
    let mut parts = Vec::with_capacity(kept.len());
    for (i, chunk) in kept.iter().enumerate() {
        parts.push(
            task(&part_prompt(label, i + 1, kept.len(), chunk))
                .map_err(|e| format!("part {} of {}: {e}", i + 1, kept.len()))?,
        );
    }

    let text = task(&reduce_prompt(label, &parts))
        .map_err(|e| format!("combining {} parts: {e}", parts.len()))?;
    Ok(Summary {
        text,
        parts: parts.len(),
        dropped,
        total_parts: total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Records what it was asked, so the test can assert the call pattern rather
    /// than the wording of prompts that are allowed to change.
    struct Recorder {
        seen: RefCell<Vec<String>>,
    }

    impl Backend for Recorder {
        fn task(&self, prompt: &str) -> Result<String, String> {
            self.seen.borrow_mut().push(prompt.to_string());
            Ok(format!("summary {}", self.seen.borrow().len()))
        }
        fn chat(&self, _: &[crate::backend::Turn], _: &str) -> Result<String, String> {
            unreachable!("summarise never chats")
        }
    }

    fn lines(n: usize) -> Vec<String> {
        (0..n)
            .map(|i| format!("12:0{i} someone: {}", "x".repeat(300)))
            .collect()
    }

    #[test]
    fn withdrawn_window_stops_before_the_next_part() {
        let r = Recorder {
            seen: RefCell::new(Vec::new()),
        };
        let result = run_when(
            &r,
            "today",
            &lines(10),
            &Limits {
                summary_chars: 1200,
                max_chunks: 5,
            },
            || r.seen.borrow().is_empty(),
        );
        assert!(result.is_err());
        assert_eq!(r.seen.borrow().len(), 1);
    }

    #[test]
    fn a_short_window_is_one_call() {
        let r = Recorder {
            seen: RefCell::new(Vec::new()),
        };
        let out = run(
            &r,
            "today",
            &lines(2),
            &Limits {
                summary_chars: 4000,
                max_chunks: 6,
            },
        )
        .unwrap();
        assert_eq!(r.seen.borrow().len(), 1);
        assert_eq!((out.parts, out.dropped), (1, 0));
    }

    #[test]
    fn a_long_window_maps_then_reduces() {
        let r = Recorder {
            seen: RefCell::new(Vec::new()),
        };
        let out = run(
            &r,
            "today",
            &lines(40),
            &Limits {
                summary_chars: 2000,
                max_chunks: 6,
            },
        )
        .unwrap();
        // one call per kept part, plus the reduce
        assert_eq!(r.seen.borrow().len(), out.parts + 1);
        assert!(out.parts > 1);
    }

    #[test]
    fn the_cap_drops_the_oldest_and_says_how_many() {
        let r = Recorder {
            seen: RefCell::new(Vec::new()),
        };
        let out = run(
            &r,
            "today",
            &lines(60),
            &Limits {
                summary_chars: 1000,
                max_chunks: 2,
            },
        )
        .unwrap();
        assert_eq!(out.parts, 2);
        assert_eq!(out.dropped, out.total_parts - 2);
        assert!(out.dropped > 0);
        // the parts kept are the newest: the last line must appear in a prompt
        let last = lines(60).last().cloned().unwrap();
        assert!(r.seen.borrow().iter().any(|p| p.contains(&last)));
    }

    #[test]
    fn a_failing_part_names_which_one() {
        struct Fails;
        impl Backend for Fails {
            fn task(&self, _: &str) -> Result<String, String> {
                Err("backend down".into())
            }
            fn chat(&self, _: &[crate::backend::Turn], _: &str) -> Result<String, String> {
                unreachable!()
            }
        }
        let e = run(
            &Fails,
            "today",
            &lines(60),
            &Limits {
                summary_chars: 1000,
                max_chunks: 2,
            },
        )
        .unwrap_err();
        assert!(e.starts_with("part 1 of 2: "), "{e}");
    }
}
