//! The bot's own character, read from a Tavern character card.
//!
//! Chaishire has one personality for the whole run. There is no switching, no
//! per-chat choice and no persona command for it, which is what lets the
//! assembled system prompt be built once at startup and stay byte-identical for
//! every message: on four cores, prefill is three to five times the cost of
//! decode, so a system turn that changes is the most expensive thing a feature
//! can do here.
//!
//! Every Tavern card format in use reads here: V1 (fields at the top level,
//! including the older Pygmalion names `char_name`, `char_persona`,
//! `world_scenario`, `char_greeting` and `example_dialogue`), V2 (fields under
//! `data`), and V3, as a `ccv3` chunk in a PNG, a JSON file, or a CHARX archive.
//! A PNG with both chunks is read from `ccv3`, as the spec and SillyTavern do.
//!
//! Lorebook entries match by whole word unless the entry says otherwise, with
//! secondary keys and their four selective logics, case sensitivity, `constant`,
//! `insertion_order`, and the V3 decorators `@@activate` and `@@dont_activate`;
//! other decorators are stripped so they never reach the model. SillyTavern's
//! camelCase export names are accepted beside the spec's snake_case ones.
//!
//! V3's `{{random}}`, `{{pick}}` and `{{roll}}` are resolved once, when the card
//! is read, from a seed taken from the character's name. Resolving them per
//! message, as a chat front end would, makes the system turn differ every time
//! and throws away the cached prefix; resolving them once keeps the prompt
//! byte-stable while still honouring the card's choices, and the same card makes
//! the same choice after a restart. `{{// comments}}`, `{{comment:}}` and
//! `{{hidden_key:}}` are removed, `{{reverse:}}` is applied. SillyTavern's
//! `extensions.depth_prompt` (the character's note) rides with the post-history
//! instructions in the live turn.
//!
//! Not supported: regex lorebook entries, which are skipped and counted (there
//! is no regex engine here, and a key that silently never matches is worse than
//! one that is visibly absent), at-depth insertion beyond the live turn, entry
//! probabilities, assets other than the icon, and greetings. `first_mes` is read
//! and ignored, because this bot never speaks first.

use crate::config::Character as CharacterCfg;
use crate::signal::Thread;
use serde_json::Value;

/// A card is a portrait plus some text. Anything larger than this is not one,
/// and reading it into memory to find that out is the attack.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;

/// Who may replace the bot's whole personality by sending it a file.
///
/// Note to Self is the account talking to itself, which means somebody who
/// already has the account. Anyone else has to be named in `character.owners`.
/// Never from a group, whatever `allow_groups` says: one personality for the
/// whole run means this is not a per-room decision, and a group is a room the
/// bot was added to rather than a list of people it trusts.
pub fn may_install(thread: &Thread, sender: &str, owners: &[String]) -> bool {
    match thread {
        Thread::Group(_) => false,
        Thread::SelfNote => true,
        Thread::Dm(_) => {
            !sender.trim().is_empty() && owners.iter().any(|o| o.trim() == sender.trim())
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Character {
    pub name: String,
    pub description: String,
    pub personality: String,
    pub scenario: String,
    /// Read and ignored: a bot that is summoned has nothing to greet.
    pub greeting: String,
    /// One demonstration exchange per `<START>` block.
    pub examples: Vec<(String, String)>,
    /// May contain `{{original}}`, which stands for the configured prompt.
    pub system_prompt: String,
    /// Goes after the conversation rather than before it, as the spec says.
    pub post_history: String,
    pub creator: String,
    pub tags: Vec<String>,
    pub lore: Vec<Lore>,
    /// Regex entries, which cannot be evaluated here; reported, not hidden.
    pub skipped_regex: usize,
    /// From `extensions.chaishire.catchphrases`, offered now and then by
    /// `catchphrase::Rhythm` rather than written into any field that is sent
    /// with every message.
    pub catchphrases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lore {
    pub keys: Vec<String>,
    /// Only consulted when the entry is `selective`, as in the spec.
    pub secondary: Vec<String>,
    pub logic: Logic,
    pub content: String,
    /// Always included, keywords or not.
    pub constant: bool,
    /// Lower goes in first, as in the spec.
    pub order: i64,
    pub case_sensitive: bool,
    /// On unless the entry turns it off: a substring key fires inside other words.
    pub whole_words: bool,
}

/// How secondary keys combine with a primary match, in SillyTavern's numbering.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Logic {
    /// At least one secondary key too.
    #[default]
    AndAny,
    /// Not every secondary key.
    NotAll,
    /// No secondary key at all.
    NotAny,
    /// Every secondary key.
    AndAll,
}

impl Lore {
    /// `lower` is `text` lowercased, passed in so a message is lowercased once
    /// rather than once per entry.
    fn fires(&self, text: &str, lower: &str) -> bool {
        if self.constant {
            return true;
        }
        let hay = if self.case_sensitive { text } else { lower };
        let hit = |k: &String| {
            if self.whole_words {
                mentions(hay, k)
            } else {
                hay.contains(k.as_str())
            }
        };
        if !self.keys.iter().any(hit) {
            return false;
        }
        if self.secondary.is_empty() {
            return true;
        }
        let n = self.secondary.iter().filter(|k| hit(k)).count();
        match self.logic {
            Logic::AndAny => n > 0,
            Logic::NotAll => n < self.secondary.len(),
            Logic::NotAny => n == 0,
            Logic::AndAll => n == self.secondary.len(),
        }
    }
}

/// A card file: a PNG with the JSON in a text chunk, a CHARX archive, or the
/// JSON itself.
pub fn read(bytes: &[u8]) -> Result<Character, String> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return from_json(&json_from_png(bytes)?);
    }
    if crate::charx::is_zip(bytes) {
        return from_json(&crate::charx::card_json(bytes)?);
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "not a character card: neither a PNG nor UTF-8 JSON".to_string())?;
    from_json(text)
}

/// `ccv3` wins over `chara`, as the V3 spec and SillyTavern both do.
pub fn json_from_png(png: &[u8]) -> Result<String, String> {
    let mut found: Option<String> = None;
    let mut at = 8;
    while at + 8 <= png.len() {
        let len = u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]) as usize;
        let kind = &png[at + 4..at + 8];
        let end = at + 8 + len;
        if end > png.len() {
            break; // truncated file: whatever was found so far still counts
        }
        if kind == b"tEXt" {
            let data = &png[at + 8..end];
            if let Some(nul) = data.iter().position(|b| *b == 0) {
                let key = String::from_utf8_lossy(&data[..nul]).to_string();
                if key == "ccv3" || (key == "chara" && found.is_none()) {
                    let raw = crate::base64::decode(&String::from_utf8_lossy(&data[nul + 1..]))?;
                    let json = String::from_utf8(raw)
                        .map_err(|_| format!("the {key} chunk is not UTF-8 JSON"))?;
                    if key == "ccv3" {
                        return Ok(json);
                    }
                    found = Some(json);
                }
            }
        }
        at = end + 4; // the CRC, which nothing here checks
    }
    found.ok_or_else(|| "this PNG has no character card in it (no ccv3 or chara chunk)".to_string())
}

pub fn from_json(json: &str) -> Result<Character, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("card JSON: {e}"))?;
    // V2 and V3 nest under `data`; V1 keeps the fields at the top level.
    let data = if root.get("data").is_some_and(Value::is_object) {
        &root["data"]
    } else {
        &root
    };
    // The first of several names that is present and not empty: the spec's,
    // then the older Pygmalion-era one.
    let field = |keys: &[&str]| -> String {
        keys.iter()
            .filter_map(|k| {
                data.get(*k)
                    .or_else(|| root.get(*k))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .find(|v| !v.is_empty())
            .unwrap_or("")
            .to_string()
    };
    // The nickname is what V3 says to call the character, so it wins.
    let name = [field(&["nickname"]), field(&["name", "char_name"])]
        .into_iter()
        .find(|n| !n.is_empty())
        .ok_or("the card has no character name")?;
    let seed = fnv(&name);
    let text = |keys: &[&str]| resolve_once(&field(keys), seed);

    let mut post_history = text(&["post_history_instructions"]);
    let note = data["extensions"]["depth_prompt"]["prompt"]
        .as_str()
        .map(|n| resolve_once(n.trim(), seed))
        .unwrap_or_default();
    if !note.is_empty() {
        post_history = if post_history.is_empty() {
            note
        } else {
            format!("{post_history}\n\n{note}")
        };
    }
    let (lore, skipped_regex) = data
        .get("character_book")
        .map(|b| parse_book(b, seed))
        .unwrap_or_default();

    let mes_example = text(&["mes_example", "example_dialogue"]);
    Ok(Character {
        examples: split_examples(&mes_example, &name),
        name,
        description: text(&["description", "char_persona"]),
        personality: text(&["personality"]),
        scenario: text(&["scenario", "world_scenario"]),
        greeting: field(&["first_mes", "char_greeting"]),
        system_prompt: text(&["system_prompt"]),
        post_history,
        creator: field(&["creator"]),
        tags: match data.get("tags") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            _ => Vec::new(),
        },
        lore,
        skipped_regex,
        catchphrases: data["extensions"]["chaishire"]["catchphrases"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|p| resolve_once(p.trim(), seed))
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// FNV-1a, for seeds: fast, stable across runs, and nothing security-relevant.
pub fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// V3's own macros, applied once at load. `{{char}}`, `{{user}}` and
/// `{{original}}` pass through untouched, for `macros` and `system` to fill in.
pub fn resolve_once(text: &str, seed: u64) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut nth = 0u64;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find("}}") else {
            out.push_str(&rest[open..]);
            return out;
        };
        let inner = &rest[open + 2..open + close];
        let lower = inner.trim_start().to_lowercase();
        let after = |prefix: &str| {
            inner.trim_start()[prefix.len()..]
                .trim_start_matches(':')
                .trim()
        };
        if lower.starts_with("//")
            || lower.starts_with("comment:")
            || lower.starts_with("hidden_key:")
        {
            // removed outright
        } else if lower.starts_with("reverse:") {
            out.extend(after("reverse").chars().rev());
        } else if lower.starts_with("random") || lower.starts_with("pick") {
            let body = after(if lower.starts_with("pick") {
                "pick"
            } else {
                "random"
            });
            // V3 separates with commas and escapes them as \, ; SillyTavern's
            // older form uses ::.
            let options: Vec<String> = if body.contains("::") {
                body.split("::").map(|o| o.trim().to_string()).collect()
            } else {
                body.replace("\\,", "\u{0}")
                    .split(',')
                    .map(|o| o.replace('\u{0}', ",").trim().to_string())
                    .collect()
            };
            if !options.is_empty() {
                let pick = (seed.wrapping_add(nth) % options.len() as u64) as usize;
                out.push_str(&options[pick]);
            }
            nth += 1;
        } else if lower.starts_with("roll") {
            let sides: u64 = after("roll")
                .trim_start_matches(['d', 'D'])
                .parse()
                .unwrap_or(0);
            if sides > 0 {
                out.push_str(&(1 + seed.wrapping_add(nth) % sides).to_string());
            }
            nth += 1;
        } else {
            out.push_str(&rest[open..open + close + 2]);
        }
        rest = &rest[open + close + 2..];
    }
    out.push_str(rest);
    out
}

/// The entries that can be used, in insertion order, and how many regex entries
/// were skipped.
fn parse_book(book: &Value, seed: u64) -> (Vec<Lore>, usize) {
    let entries = match &book["entries"] {
        Value::Array(items) => items.clone(),
        // SillyTavern world files key entries by uid
        Value::Object(map) => map.values().cloned().collect(),
        _ => return (Vec::new(), 0),
    };
    let mut skipped_regex = 0;
    let mut out: Vec<Lore> = Vec::new();
    for e in &entries {
        // The spec's snake_case first, then SillyTavern's camelCase, each either
        // on the entry or under its extensions.
        let get = |names: &[&str]| -> Option<&Value> {
            names.iter().find_map(|n| {
                e.get(*n)
                    .filter(|v| !v.is_null())
                    .or_else(|| e["extensions"].get(*n).filter(|v| !v.is_null()))
            })
        };
        let flag =
            |names: &[&str], default: bool| get(names).and_then(Value::as_bool).unwrap_or(default);
        let enabled = get(&["enabled"])
            .and_then(Value::as_bool)
            .unwrap_or_else(|| !flag(&["disable"], false));
        if !enabled {
            continue;
        }
        if flag(&["use_regex", "useRegex"], false) {
            skipped_regex += 1;
            continue;
        }
        let Some(raw) = e["content"].as_str() else {
            continue;
        };
        let (decorators, content) = split_decorators(raw);
        if decorators.iter().any(|d| d == "dont_activate") {
            continue;
        }
        let content = resolve_once(&content, seed);
        if content.is_empty() {
            continue;
        }
        let case_sensitive = flag(&["case_sensitive", "caseSensitive"], false);
        let keys_of = |names: &[&str]| -> Vec<String> {
            names
                .iter()
                .filter_map(|k| e.get(*k))
                .flat_map(|v| match v {
                    Value::Array(items) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>(),
                    Value::String(s) => s.split(',').map(|p| p.trim().to_string()).collect(),
                    _ => Vec::new(),
                })
                .map(|k| {
                    let k = k.trim().to_string();
                    if case_sensitive { k } else { k.to_lowercase() }
                })
                .filter(|k| !k.is_empty())
                .collect()
        };
        let keys = keys_of(&["keys", "key"]);
        let constant = flag(&["constant"], false) || decorators.iter().any(|d| d == "activate");
        if keys.is_empty() && !constant {
            continue; // nothing could ever match it
        }
        let selective = flag(&["selective"], false);
        let secondary = if selective {
            keys_of(&["secondary_keys", "keysecondary"])
        } else {
            Vec::new()
        };
        let logic = match get(&["selectiveLogic", "selective_logic"]).and_then(Value::as_i64) {
            Some(1) => Logic::NotAll,
            Some(2) => Logic::NotAny,
            Some(3) => Logic::AndAll,
            _ => Logic::AndAny,
        };
        out.push(Lore {
            keys,
            secondary,
            logic,
            content,
            constant,
            order: get(&["insertion_order", "order"])
                .and_then(Value::as_i64)
                .unwrap_or(100),
            case_sensitive,
            whole_words: flag(&["match_whole_words", "matchWholeWords"], true),
        });
    }
    out.sort_by_key(|l| l.order);
    (out, skipped_regex)
}

/// V3 decorators are lines at the top of an entry that start with `@@`. They
/// are instructions to the front end, never text for the model.
fn split_decorators(content: &str) -> (Vec<String>, String) {
    let mut decorators = Vec::new();
    let mut lines = content.lines().peekable();
    while let Some(line) = lines.peek() {
        let t = line.trim();
        if !t.starts_with("@@") {
            break;
        }
        let name = t
            .trim_start_matches('@')
            .split_whitespace()
            .next()
            .unwrap_or("");
        decorators.push(name.to_lowercase());
        lines.next();
    }
    (
        decorators,
        lines.collect::<Vec<_>>().join("\n").trim().to_string(),
    )
}

/// `<START>` blocks into user and reply pairs. A block with several exchanges
/// becomes several pairs; a trailing user line with no reply is dropped, since
/// an example the model has to finish is a prompt for it to ramble.
fn split_examples(raw: &str, name: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    // Pygmalion-era example_dialogue has no <START> at all: it is one block.
    let raw = if raw.contains("<START>") {
        raw.to_string()
    } else {
        format!("<START>\n{raw}")
    };
    for block in raw.split("<START>").skip(1) {
        let mut user: Option<String> = None;
        let mut reply: Option<String> = None;
        for line in block.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (who, said) = match line.split_once(':') {
                Some((who, said)) => (who.trim(), said.trim()),
                None => continue,
            };
            let is_char = who.eq_ignore_ascii_case(name)
                || who.eq_ignore_ascii_case("{{char}}")
                || who.eq_ignore_ascii_case("<BOT>")
                || who.eq_ignore_ascii_case("<CHAR>");
            if is_char {
                if let Some(u) = user.take() {
                    reply = Some(said.to_string());
                    out.push((u, said.to_string()));
                } else if let Some((_, last)) = out.last_mut().filter(|_| reply.is_some()) {
                    // a second line from the character continues its reply
                    last.push(' ');
                    last.push_str(said);
                }
            } else {
                reply = None;
                user = Some(said.to_string());
            }
        }
    }
    out
}

impl Character {
    /// The system turn, built once. `base` is the configured prompt, which the
    /// card's own `system_prompt` can wrap with `{{original}}`; without one it
    /// comes first and the card's description follows.
    ///
    /// `user_label` is deliberately not a sender's name. Substituting the person
    /// who happens to be talking would make this string differ per speaker, and
    /// with it every cached token after it.
    pub fn system(&self, base: &str, user_label: &str) -> String {
        let mut parts: Vec<String> = Vec::new();
        let main = if self.system_prompt.is_empty() {
            base.trim().to_string()
        } else {
            self.system_prompt.replace("{{original}}", base.trim())
        };
        parts.push(main);
        parts.push(self.description.clone());
        if !self.personality.is_empty() {
            parts.push(format!("{}'s personality: {}", self.name, self.personality));
        }
        if !self.scenario.is_empty() {
            parts.push(format!("Scenario: {}", self.scenario));
        }
        let joined = parts
            .iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        self.macros(&joined, user_label)
    }

    /// Lore for one message plus the card's post-history instructions, to be
    /// sent after the conversation rather than before it. That is where the spec
    /// puts post-history, and it is also the only place a per-message string can
    /// go without invalidating the cached prefix that holds the system turn, the
    /// examples and the history.
    pub fn tail(&self, text: &str, budget_chars: usize, user_label: &str) -> String {
        let mut out = String::new();
        let lower = text.to_lowercase();
        for entry in &self.lore {
            if !entry.fires(text, &lower) {
                continue;
            }
            if out.len() + entry.content.len() + 1 > budget_chars {
                break; // oldest-first by insertion order, so the cut is the tail
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&entry.content);
        }
        if !self.post_history.is_empty() {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&self.post_history);
        }
        self.macros(&out, user_label)
    }

    /// `{{char}}`, `{{user}}` and the legacy forms, for text that does not go
    /// through `system` or `tail`, such as a catchphrase.
    pub fn fill(&self, text: &str, user_label: &str) -> String {
        self.macros(text, user_label)
    }

    fn macros(&self, text: &str, user_label: &str) -> String {
        let mut out = text.to_string();
        for (from, to) in [
            ("{{char}}", self.name.as_str()),
            ("{{Char}}", self.name.as_str()),
            ("<BOT>", self.name.as_str()),
            ("<CHAR>", self.name.as_str()),
            ("{{user}}", user_label),
            ("{{User}}", user_label),
            ("<USER>", user_label),
        ] {
            if out.contains(from) {
                out = out.replace(from, to);
            }
        }
        out
    }

    /// One line for --check and /introduce.
    pub fn summary(&self) -> String {
        let mut line = self.name.clone();
        if !self.creator.is_empty() {
            line.push_str(&format!(" by {}", self.creator));
        }
        line.push_str(&format!(
            ", {} example(s), {} lore entr{}",
            self.examples.len(),
            self.lore.len(),
            if self.lore.len() == 1 { "y" } else { "ies" }
        ));
        if !self.catchphrases.is_empty() {
            line.push_str(&format!(", {} catchphrase(s)", self.catchphrases.len()));
        }
        if self.skipped_regex > 0 {
            line.push_str(&format!(
                " ({} regex entr{} skipped: no regex engine here)",
                self.skipped_regex,
                if self.skipped_regex == 1 { "y" } else { "ies" }
            ));
        }
        line
    }
}

/// A lore key matches as a whole word or phrase, which is SillyTavern's default
/// too. A substring test fired `node` on "nodes" and "anode", and `sanity` inside
/// "insanity": an entry about a character's death landing in a chat about
/// JavaScript. The boundary only applies on a side where the key itself starts
/// or ends with a letter or digit, so a key like `alice,` still works.
fn mentions(haystack: &str, key: &str) -> bool {
    let word = |c: char| c.is_alphanumeric();
    let starts_word = key.chars().next().is_some_and(word);
    let ends_word = key.chars().next_back().is_some_and(word);
    haystack.match_indices(key).any(|(i, _)| {
        let before = haystack[..i].chars().next_back();
        let after = haystack[i + key.len()..].chars().next();
        (!starts_word || !before.is_some_and(word)) && (!ends_word || !after.is_some_and(word))
    })
}

/// Reads the card named in the config. None when none is configured, and also
/// when the path is named but nothing is there yet: the path has to be nameable
/// before a card can be sent to it, so a missing file means "no card yet" and
/// the bot runs on the prompt in `[llm]`.
///
/// A file that exists and will not parse is still an error, because that is the
/// case where the bot would otherwise run a personality nobody chose.
pub fn load(cfg: &CharacterCfg) -> Result<Option<Character>, String> {
    if cfg.card.trim().is_empty() {
        return Ok(None);
    }
    let path = std::path::Path::new(cfg.card.trim());
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    read(&bytes)
        .map(Some)
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_account_or_a_named_owner_may_replace_the_personality() {
        let owners = vec!["UUID-OWNER-HERE".to_string()];
        assert!(may_install(&Thread::SelfNote, "anyone", &owners));
        assert!(may_install(
            &Thread::Dm("UUID-OWNER-HERE".into()),
            "UUID-OWNER-HERE",
            &owners
        ));
        assert!(!may_install(
            &Thread::Dm("UUID-OTHER-HERE".into()),
            "UUID-OTHER-HERE",
            &owners
        ));
        // a group is a room, not a list of people the bot trusts
        assert!(!may_install(
            &Thread::Group("GROUP-ID-HERE".into()),
            "UUID-OWNER-HERE",
            &owners
        ));
        // no owners configured means only the account itself
        assert!(!may_install(&Thread::Dm("x".into()), "x", &[]));
        assert!(!may_install(&Thread::Dm("".into()), "", &owners));
    }

    fn png_card(key: &str, json: &str) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in [
            (&b"IHDR"[..], vec![0u8; 13]),
            (&b"tEXt"[..], {
                let mut d = key.as_bytes().to_vec();
                d.push(0);
                d.extend(crate::base64::encode(json.as_bytes()).bytes());
                d
            }),
            (&b"IEND"[..], Vec::new()),
        ] {
            png.extend((data.len() as u32).to_be_bytes());
            png.extend(kind);
            png.extend(&data);
            png.extend([0u8; 4]);
        }
        png
    }

    #[test]
    fn a_v2_card_in_a_png() {
        let json = r#"{"spec":"chara_card_v2","data":{
            "name":"Dinah","description":"A cat.","personality":"Cryptic.",
            "scenario":"A chat.","first_mes":"Hello.","creator":"someone",
            "tags":["cat","wonderland"],
            "mes_example":"<START>\nYOU: hi\nDinah: Mrrp.\n<START>\n{{user}}: what now\n{{char}}: Later."
        }}"#;
        let c = read(&png_card("chara", json)).unwrap();
        assert_eq!(c.name, "Dinah");
        assert_eq!(c.description, "A cat.");
        assert_eq!(c.greeting, "Hello.");
        assert_eq!(c.tags, ["cat", "wonderland"]);
        assert_eq!(
            c.examples,
            [
                ("hi".to_string(), "Mrrp.".to_string()),
                ("what now".to_string(), "Later.".to_string())
            ]
        );
        assert!(c.summary().starts_with("Dinah by someone, 2 example(s)"));
    }

    #[test]
    fn v3_wins_over_v2_and_v1_fields_are_read() {
        // both chunks present: ccv3 is the one that counts
        let mut png = png_card("chara", r#"{"data":{"name":"Old"}}"#);
        let v3 = png_card("ccv3", r#"{"spec":"chara_card_v3","data":{"name":"New"}}"#);
        // splice the ccv3 chunk in before the IEND of the first
        let at = png.len() - 12;
        let chunk = v3[v3.len() - 12 - (v3.len() - 33 - 12)..v3.len() - 12].to_vec();
        png.splice(at..at, chunk);
        assert_eq!(read(&png).unwrap().name, "New");

        // V1: no spec, fields at the top level, and a JSON file rather than a PNG
        let v1 = r#"{"name":"Iris","description":"d","personality":"p"}"#;
        let c = read(v1.as_bytes()).unwrap();
        assert_eq!((c.name.as_str(), c.description.as_str()), ("Iris", "d"));
        // a nickname is what to call them
        let nick = r#"{"data":{"name":"Dinah","nickname":"Cheshire"}}"#;
        assert_eq!(from_json(nick).unwrap().name, "Cheshire");
    }

    #[test]
    fn rubbish_is_refused_with_a_reason() {
        assert!(read(b"\x89PNG\r\n\x1a\nnothing here").is_err());
        assert!(
            read(b"{\"data\":{}}")
                .unwrap_err()
                .contains("no character name")
        );
        assert!(
            read(&[0xff, 0xd8, 0xff])
                .unwrap_err()
                .contains("not a character card")
        );
        assert!(read(b"{not json").unwrap_err().contains("card JSON"));
    }

    fn dinah() -> Character {
        from_json(
            r#"{"data":{
                "name":"Dinah","description":"A cat who is {{char}}.",
                "personality":"Cryptic.","scenario":"{{user}} talks, {{char}} answers.",
                "system_prompt":"{{original}} Three sentences.",
                "post_history_instructions":"Stay {{char}}.",
                "character_book":{"entries":[
                    {"keys":["alice"],"content":"She loved Alice.","insertion_order":100},
                    {"keys":["node","outer one"],"content":"Node saved her.","insertion_order":101},
                    {"content":"She is a cat.","constant":true,"insertion_order":99},
                    {"keys":["gone"],"content":"disabled","enabled":false}
                ]}}}"#,
        )
        .unwrap()
    }

    #[test]
    fn the_system_turn_is_assembled_once_and_does_not_move() {
        let c = dinah();
        let s = c.system("Base prompt.", "the person you are talking to");
        assert!(s.starts_with("Base prompt. Three sentences."), "{s}");
        assert!(s.contains("A cat who is Dinah."));
        assert!(s.contains("Dinah's personality: Cryptic."));
        assert!(s.contains("Scenario: the person you are talking to talks, Dinah answers."));
        // no macro left behind, and the same input gives the same bytes
        assert!(!s.contains("{{"));
        assert_eq!(s, c.system("Base prompt.", "the person you are talking to"));
        // without a card system_prompt the configured one simply comes first
        let mut plain = c.clone();
        plain.system_prompt = String::new();
        assert!(
            plain
                .system("Base prompt.", "x")
                .starts_with("Base prompt.\n\n")
        );
    }

    #[test]
    fn pygmalion_era_v1_cards_read() {
        let c = from_json(
            r#"{"char_name":"Old","char_persona":"You are old.","world_scenario":"A room.",
                "char_greeting":"Hm.","example_dialogue":"You: hello\nOld: Hm. Hello."}"#,
        )
        .unwrap();
        assert_eq!(c.name, "Old");
        assert_eq!(c.description, "You are old.");
        assert_eq!(c.scenario, "A room.");
        assert_eq!(c.greeting, "Hm.");
        // no <START> at all, so the whole thing is one block
        assert_eq!(
            c.examples,
            vec![("hello".to_string(), "Hm. Hello.".to_string())]
        );
    }

    #[test]
    fn v3_macros_resolve_once_and_stay_put() {
        assert_eq!(
            resolve_once(
                "{{// a note}}Hi {{reverse:tac}}, {{user}}.{{comment: x}}",
                1
            ),
            "Hi cat, {{user}}."
        );
        let a = resolve_once("{{random: red, green, blue}}", 42);
        assert!(["red", "green", "blue"].contains(&a.as_str()), "{a}");
        assert_eq!(
            a,
            resolve_once("{{random: red, green, blue}}", 42),
            "stable per card"
        );
        assert_eq!(resolve_once("{{pick: a\\, b, c}}", 0), "a, b");
        assert!(["x", "y"].contains(&resolve_once("{{random::x::y}}", 3).as_str()));
        let roll: u64 = resolve_once("{{roll: d6}}", 9).parse().unwrap();
        assert!((1..=6).contains(&roll));
        assert_eq!(
            resolve_once("{{char}} and {{original}}", 5),
            "{{char}} and {{original}}"
        );
        assert_eq!(
            resolve_once("open {{ never closed", 5),
            "open {{ never closed"
        );
    }

    #[test]
    fn the_characters_note_rides_with_the_post_history() {
        let c = from_json(
            r#"{"data":{"name":"N","post_history_instructions":"Be brief.",
                "extensions":{"depth_prompt":{"prompt":"Stay calm.","depth":4}}}}"#,
        )
        .unwrap();
        assert_eq!(c.post_history, "Be brief.\n\nStay calm.");
    }

    fn book(entries: &str) -> Character {
        from_json(&format!(
            r#"{{"data":{{"name":"N","character_book":{{"entries":[{entries}]}}}}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn secondary_keys_follow_their_logic() {
        let and_any =
            book(r#"{"keys":["grimm"],"secondary_keys":["book"],"selective":true,"content":"A."}"#);
        assert!(
            and_any
                .tail("grimm wrote a book", 1000, "you")
                .contains("A.")
        );
        assert!(!and_any.tail("grimm is here", 1000, "you").contains("A."));
        let not_any = book(
            r#"{"keys":["grimm"],"secondary_keys":["book"],"selective":true,
                "extensions":{"selectiveLogic":2},"content":"B."}"#,
        );
        assert!(not_any.tail("grimm is here", 1000, "you").contains("B."));
        assert!(
            !not_any
                .tail("grimm wrote a book", 1000, "you")
                .contains("B.")
        );
        // not selective: the secondary keys are ignored, as the spec says
        let plain = book(r#"{"keys":["grimm"],"secondary_keys":["book"],"content":"C."}"#);
        assert!(plain.tail("grimm is here", 1000, "you").contains("C."));
    }

    #[test]
    fn case_and_whole_word_flags_are_honoured() {
        let c = book(
            r#"{"keys":["Node"],"case_sensitive":true,"content":"Cased."},
               {"key":["cat"],"matchWholeWords":false,"content":"Loose."}"#,
        );
        assert!(c.tail("ask Node", 1000, "you").contains("Cased."));
        assert!(!c.tail("ask node", 1000, "you").contains("Cased."));
        assert!(c.tail("a catalogue", 1000, "you").contains("Loose."));
    }

    #[test]
    fn regex_entries_are_counted_and_decorators_never_reach_the_model() {
        let c = book(
            r#"{"keys":["/gr.mm/i"],"use_regex":true,"content":"Regex."},
               {"keys":["x"],"content":"@@depth 4\n@@activate\nAlways here."},
               {"keys":["mat"],"content":"@@dont_activate\nNever."}"#,
        );
        assert_eq!(c.skipped_regex, 1);
        assert!(
            c.summary().contains("1 regex entry skipped"),
            "{}",
            c.summary()
        );
        let tail = c.tail("nothing relevant", 1000, "you");
        assert_eq!(tail, "Always here.");
        assert!(!c.tail("a mat", 1000, "you").contains("Never"));
    }

    #[test]
    fn catchphrases_come_from_the_cards_own_extension() {
        let c = from_json(
            r#"{"data":{"name":"N","extensions":{"chaishire":{"catchphrases":
                ["Meow.", "  ", "{{reverse:olleh}}"]}}}}"#,
        )
        .unwrap();
        assert_eq!(
            c.catchphrases,
            vec!["Meow.".to_string(), "hello".to_string()]
        );
        assert!(c.summary().contains("2 catchphrase(s)"));
    }

    #[test]
    fn a_charx_archive_reads_like_any_other_card() {
        let zip =
            crate::base64::decode(include_str!("../fixtures/charx/card.charx.b64").trim()).unwrap();
        let c = read(&zip).unwrap();
        assert_eq!(c.name, "Testcat");
        assert_eq!(c.examples.len(), 1);
        // the fixture's lore entry carries a @@depth decorator
        assert_eq!(c.tail("on the mat", 1000, "you"), "You like mats.");
    }

    #[test]
    fn lore_keys_match_whole_words_only() {
        assert!(mentions("ask node about it", "node"));
        assert!(mentions("node.", "node"));
        assert!(!mentions("two nodes and an anode", "node"));
        assert!(!mentions("pure insanity", "sanity"));
        assert!(mentions("the outer one, again", "outer one"));
        assert!(mentions("alice, come here", "alice,"));
        assert!(!mentions("malice, surely", "alice,"));
        assert!(mentions("what is may-may doing", "may-may"));
        assert!(!mentions("grimmer", "grimm"));
    }

    #[test]
    fn lore_rides_in_the_tail_and_only_when_mentioned() {
        let c = dinah();
        let quiet = c.tail("what time is the tram", 1000, "you");
        assert!(
            quiet.contains("She is a cat."),
            "constant entries always go"
        );
        assert!(!quiet.contains("Alice"));
        assert!(quiet.ends_with("Stay Dinah."), "{quiet}");

        let hit = c.tail("is Alice coming", 1000, "you");
        assert!(hit.contains("She loved Alice."));
        assert!(!hit.contains("Node saved her."));
        // a second key on the same entry, and case does not matter
        assert!(
            c.tail("ask the OUTER ONE", 1000, "you")
                .contains("Node saved her.")
        );
        // disabled entries never load
        assert!(!c.tail("gone", 1000, "you").contains("disabled"));

        // the budget cuts, and the post-history line still gets through
        let tight = c.tail("is Alice coming", 20, "you");
        assert!(tight.contains("She is a cat."));
        assert!(!tight.contains("She loved Alice."));
        assert!(tight.contains("Stay Dinah."));
    }
}
