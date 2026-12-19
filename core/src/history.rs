//! One thread's recent conversation, trimmed so the server's prefix cache
//! survives it.
//!
//! The old rule dropped the oldest turn whenever a new one arrived past the cap.
//! That keeps the window full, and it also moves every remaining turn on every
//! message, so llama-server finds its cached copy of the history one turn out of
//! line each time and re-evaluates the lot. Here the history only grows until it
//! is over a limit, and is then cut back to half in one go. Between two cuts it
//! is append-only, so each message pays for its own new turn and nothing else.
//!
//! Two limits, turns and tokens, because either alone is wrong: eight one-line
//! exchanges waste most of a token budget, and one pasted page fills it.

use crate::backend::Turn;
use std::collections::VecDeque;

/// What a chat template wraps around each turn, in tokens. An estimate: it is
/// the role marker and an end-of-turn token or two, and it only has to keep a
/// thread of many short turns from looking free.
pub const TURN_OVERHEAD: usize = 4;

#[derive(Debug, Default, Clone)]
pub struct History {
    turns: VecDeque<Turn>,
    sizes: VecDeque<usize>,
    tokens: usize,
}

impl History {
    /// `tokens` is the turn's size as the model will count it, without the
    /// template overhead, which is added here.
    pub fn push(&mut self, turn: Turn, tokens: usize) {
        let size = tokens + TURN_OVERHEAD;
        self.tokens += size;
        self.turns.push_back(turn);
        self.sizes.push_back(size);
    }

    pub fn turns(&self) -> impl Iterator<Item = &Turn> {
        self.turns.iter()
    }

    pub fn len(&self) -> usize {
        self.turns.len()
    }

    pub fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    pub fn tokens(&self) -> usize {
        self.tokens
    }

    fn pop_front(&mut self) {
        if self.turns.pop_front().is_some() {
            self.tokens -= self.sizes.pop_front().unwrap_or(0);
        }
    }

    /// Cuts back to half of both limits once either is exceeded, and does
    /// nothing otherwise. Returns how many turns went. `max_tokens` 0 means no
    /// token limit; `max_turns` 0 means no history at all.
    ///
    /// The newest exchange always stays, even when it alone is over the token
    /// limit: the reply it holds is what the next message is most likely about.
    pub fn trim(&mut self, max_turns: usize, max_tokens: usize) -> usize {
        let before = self.len();
        if max_turns == 0 {
            *self = Self::default();
            return before;
        }
        let over_tokens = |h: &Self, limit: usize| max_tokens > 0 && h.tokens > limit;
        if self.len() <= max_turns && !over_tokens(self, max_tokens) {
            return 0;
        }
        let (turn_floor, token_floor) = (max_turns / 2, max_tokens / 2);
        while self.len() > 2 && (self.len() > turn_floor || over_tokens(self, token_floor)) {
            self.pop_front();
        }
        // Some chat templates refuse an assistant turn straight after the last
        // example's reply, so the history has to open on a user turn.
        while self.len() > 1 && self.turns.front().is_some_and(|t| t.role != "user") {
            self.pop_front();
        }
        before - self.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(role: &'static str, n: usize) -> Turn {
        Turn {
            role,
            content: format!("{role} {n}"),
        }
    }

    fn exchange(h: &mut History, n: usize, tokens: usize) {
        h.push(turn("user", n), tokens);
        h.push(turn("assistant", n), tokens);
    }

    #[test]
    fn under_both_limits_nothing_moves() {
        let mut h = History::default();
        for n in 0..4 {
            exchange(&mut h, n, 10);
            assert_eq!(h.trim(16, 1000), 0);
        }
        assert_eq!(h.len(), 8);
        assert_eq!(h.tokens(), 8 * (10 + TURN_OVERHEAD));
    }

    #[test]
    fn over_the_turn_cap_it_halves_and_then_stays_put() {
        let mut h = History::default();
        let mut cuts = 0;
        for n in 0..20 {
            exchange(&mut h, n, 5);
            if h.trim(8, 0) > 0 {
                cuts += 1;
            }
            assert!(h.len() <= 8);
        }
        // Twenty exchanges against a cap of four: a handful of cuts, not one
        // per message, which is the whole point.
        assert!(cuts > 0 && cuts <= 10, "{cuts} cuts");
        assert_eq!(h.turns().next().unwrap().role, "user");
    }

    #[test]
    fn between_cuts_the_history_only_grows_at_the_end() {
        let mut h = History::default();
        for n in 0..5 {
            exchange(&mut h, n, 5);
            h.trim(8, 0);
        }
        // After the cut at the fifth exchange, the next ones only append, so
        // the front of the history is byte-identical from message to message.
        let front: Vec<String> = h.turns().map(|t| t.content.clone()).collect();
        exchange(&mut h, 5, 5);
        assert_eq!(h.trim(8, 0), 0);
        let after: Vec<String> = h.turns().map(|t| t.content.clone()).collect();
        assert_eq!(after[..front.len()], front[..]);
    }

    #[test]
    fn the_token_budget_cuts_to_half_of_itself() {
        let mut h = History::default();
        for n in 0..3 {
            exchange(&mut h, n, 96);
        }
        assert_eq!(h.trim(100, 1000), 0, "600 tokens is under 1000");
        exchange(&mut h, 3, 96);
        exchange(&mut h, 4, 96);
        assert_eq!(h.trim(100, 1000), 0, "exactly 1000 is not over 1000");
        exchange(&mut h, 5, 96);
        assert!(h.trim(100, 1000) > 0, "1200 tokens is over");
        assert!(h.tokens() <= 500, "{}", h.tokens());
    }

    #[test]
    fn the_newest_exchange_survives_even_when_it_is_too_big() {
        let mut h = History::default();
        exchange(&mut h, 0, 10);
        exchange(&mut h, 1, 5000);
        h.trim(16, 1000);
        assert_eq!(h.len(), 2);
        assert_eq!(h.turns().next().unwrap().content, "user 1");
    }

    #[test]
    fn no_history_at_all_when_turns_is_zero() {
        let mut h = History::default();
        exchange(&mut h, 0, 10);
        assert_eq!(h.trim(0, 0), 2);
        assert!(h.is_empty());
        assert_eq!(h.tokens(), 0);
    }
}
