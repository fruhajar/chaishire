//! A character's catchphrases, used now and then instead of in every reply.
//!
//! A catchphrase written into the description is recited in every message,
//! which three rounds of live replies proved. So the card keeps them apart, in
//! `extensions.chaishire.catchphrases`, and the bot offers one in the live turn
//! only when this thread has gone `gap` replies without one, and then only by
//! chance. The offer is permission, not an order: the model is told to use it
//! once if it fits and to leave it out otherwise. A phrase the model uses on its
//! own counts as a use too, so the gap restarts either way.
//!
//! The live turn is the one slot that changes per message anyway, so none of
//! this touches the cached prefix.

/// Per thread: how long since a phrase, and which one comes next.
#[derive(Debug, Clone)]
pub struct Rhythm {
    since: usize,
    next: usize,
    rng: u64,
}

impl Rhythm {
    /// Starts eligible, so a newly started character can show its voice early;
    /// the chance still decides.
    pub fn new(seed: u64, gap: usize) -> Self {
        Self {
            since: gap,
            next: (seed % 7) as usize,
            rng: seed | 1,
        }
    }

    /// xorshift64, as a fraction in [0, 1). Nothing here needs more than that.
    fn roll(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        (x >> 40) as f32 / (1u64 << 24) as f32
    }

    /// The phrase to offer with the next reply, if it is time for one. Taken in
    /// turn, so the same one does not come back twice in a row.
    pub fn offer<'a>(&mut self, phrases: &'a [String], gap: usize, chance: f32) -> Option<&'a str> {
        if phrases.is_empty() || chance <= 0.0 || self.since < gap {
            return None;
        }
        if self.roll() >= chance {
            return None;
        }
        let i = self.next % phrases.len();
        self.next = i + 1;
        Some(phrases[i].as_str())
    }

    /// After a reply. True when it contained one of the phrases, offered or
    /// not, which restarts the gap.
    pub fn heard(&mut self, reply: &str, phrases: &[String]) -> bool {
        if phrases.iter().any(|p| used(reply, p)) {
            self.since = 0;
            true
        } else {
            self.since += 1;
            false
        }
    }
}

/// The line that goes into the live turn with an offer.
pub fn hint(phrase: &str) -> String {
    format!(
        "If it fits naturally, you may use this phrase of yours once in this reply: \
         \"{phrase}\". If it does not fit, leave it out."
    )
}

fn normalise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Whether `reply` uses `phrase`, ignoring case and punctuation. A long phrase
/// is often kept at its start and bent at its end, so its first four words are
/// enough.
pub fn used(reply: &str, phrase: &str) -> bool {
    let (reply, phrase) = (normalise(reply), normalise(phrase));
    if phrase.is_empty() {
        return false;
    }
    let has = |needle: &str| format!(" {reply} ").contains(&format!(" {needle} "));
    if has(&phrase) {
        return true;
    }
    let words: Vec<&str> = phrase.split(' ').collect();
    words.len() >= 5 && has(&words[..4].join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phrases() -> Vec<String> {
        vec![
            "I'm everywhere and nowhere.".into(),
            "Sanity and madness are not so different, meow.".into(),
        ]
    }

    #[test]
    fn recognises_a_phrase_through_case_and_punctuation() {
        assert!(used(
            "Oh. i'm EVERYWHERE and nowhere!",
            "I'm everywhere and nowhere."
        ));
        assert!(used(
            "Sanity and madness are not that far apart",
            &phrases()[1]
        ));
        assert!(!used("everywhere, really", "I'm everywhere and nowhere."));
        assert!(!used("fufufu", "Fufu."), "whole words only");
        assert!(used("Fufu. Fine.", "Fufu."));
    }

    #[test]
    fn nothing_is_offered_inside_the_gap() {
        let p = phrases();
        let mut r = Rhythm::new(1, 3);
        // spend the head start
        r.heard("I'm everywhere and nowhere.", &p);
        for _ in 0..3 {
            assert_eq!(r.offer(&p, 3, 1.0), None);
            r.heard("plain answer", &p);
        }
        assert!(r.offer(&p, 3, 1.0).is_some(), "three plain replies later");
    }

    #[test]
    fn over_many_replies_the_rate_is_low_but_not_zero() {
        let p = phrases();
        let mut r = Rhythm::new(0x5eed, 5);
        let (mut offers, n) = (0, 1000);
        for _ in 0..n {
            match r.offer(&p, 5, 0.35) {
                // the model takes the offer
                Some(phrase) => {
                    offers += 1;
                    r.heard(phrase, &p);
                }
                None => {
                    r.heard("a plain reply", &p);
                }
            }
        }
        // gap 5 plus about three rolls: one reply in eight or so
        assert!((60..=200).contains(&offers), "{offers} offers in {n}");
    }

    #[test]
    fn a_phrase_used_unprompted_restarts_the_gap() {
        let p = phrases();
        let mut r = Rhythm::new(3, 4);
        assert!(r.heard("Sanity and madness are not so different", &p));
        assert_eq!(r.offer(&p, 4, 1.0), None);
    }

    #[test]
    fn phrases_take_turns() {
        let p = phrases();
        let mut r = Rhythm::new(0, 0);
        let a = r.offer(&p, 0, 1.0).unwrap();
        let b = r.offer(&p, 0, 1.0).unwrap();
        assert_ne!(a, b);
        assert!(r.offer(&[], 0, 1.0).is_none());
        assert!(hint(a).contains(a));
    }
}
