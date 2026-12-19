//! The bot's own character, read from a Tavern character card.
//!
//! Chaishire has one personality for the whole run. There is no switching, no
//! per-chat choice and no persona command for it, which is what lets the
//! assembled system prompt be built once at startup and stay byte-identical for
//! every message: on four cores, prefill is three to five times the cost of
//! decode, so a system turn that changes is the most expensive thing a feature
//! can do here.
//!
//! What is supported of the V2/V3 spec: the fields under `data` or at the top
//! level (V1), `ccv3` preferred over `chara` in a PNG, raw JSON files, the
//! `{{char}}`, `{{user}}`, `{{original}}` and legacy `<BOT>`/`<USER>`/`<CHAR>`
//! macros, `mes_example` split on `<START>`, and `character_book` entries by
//! keyword with a character budget.
//!
//! What is not, deliberately: `{{random}}` and `{{pick}}` (they would make the
//! prompt differ per message, which is the thing to avoid), secondary keys,
//! regex entries, V3 decorators, at-depth insertion, assets and greetings.
//! `first_mes` is read and ignored, because this bot never speaks first.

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
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lore {
    pub keys: Vec<String>,
    pub content: String,
    /// Always included, keywords or not.
    pub constant: bool,
    /// Lower goes in first, as in the spec.
    pub order: i64,
}

/// A card file: a PNG with the JSON in a text chunk, or the JSON itself.
pub fn read(bytes: &[u8]) -> Result<Character, String> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return from_json(&json_from_png(bytes)?);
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
    let field = |key: &str| -> String {
        data.get(key)
            .or_else(|| root.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    // The nickname is what V3 says to call the character, so it wins.
    let name = [field("nickname"), field("name")]
        .into_iter()
        .find(|n| !n.is_empty())
        .ok_or("the card has no character name")?;

    let mes_example = field("mes_example");
    Ok(Character {
        examples: split_examples(&mes_example, &name),
        name,
        description: field("description"),
        personality: field("personality"),
        scenario: field("scenario"),
        greeting: field("first_mes"),
        system_prompt: field("system_prompt"),
        post_history: field("post_history_instructions"),
        creator: field("creator"),
        tags: match data.get("tags") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            _ => Vec::new(),
        },
        lore: data
            .get("character_book")
            .map(parse_book)
            .unwrap_or_default(),
    })
}

fn parse_book(book: &Value) -> Vec<Lore> {
    let entries = match &book["entries"] {
        Value::Array(items) => items.clone(),
        // SillyTavern world files key entries by uid
        Value::Object(map) => map.values().cloned().collect(),
        _ => return Vec::new(),
    };
    let mut out: Vec<Lore> = entries
        .iter()
        .filter(|e| {
            e["enabled"]
                .as_bool()
                .unwrap_or_else(|| !e["disable"].as_bool().unwrap_or(false))
        })
        .filter_map(|e| {
            let content = e["content"].as_str()?.trim();
            if content.is_empty() {
                return None;
            }
            let keys = ["keys", "key"]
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
                .map(|k| k.trim().to_lowercase())
                .filter(|k| !k.is_empty())
                .collect::<Vec<_>>();
            let constant = e["constant"].as_bool().unwrap_or(false);
            if keys.is_empty() && !constant {
                return None; // nothing could ever match it
            }
            Some(Lore {
                keys,
                content: content.to_string(),
                constant,
                order: e["insertion_order"]
                    .as_i64()
                    .or_else(|| e["order"].as_i64())
                    .unwrap_or(100),
            })
        })
        .collect();
    out.sort_by_key(|l| l.order);
    out
}

/// `<START>` blocks into user and reply pairs. A block with several exchanges
/// becomes several pairs; a trailing user line with no reply is dropped, since
/// an example the model has to finish is a prompt for it to ramble.
fn split_examples(raw: &str, name: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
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
        let haystack = text.to_lowercase();
        for entry in &self.lore {
            if !entry.constant && !entry.keys.iter().any(|k| mentions(&haystack, k)) {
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
