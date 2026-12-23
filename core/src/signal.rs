use crate::rpc::Rpc;
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Thread {
    SelfNote,
    Dm(String),
    Group(String),
}

/// A Signal attachment, whether or not signal-cli downloaded it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Attachment {
    /// Only a usable local id can address a file on disk.
    pub id: Option<String>,
    pub content_type: String,
    pub filename: Option<String>,
    pub size: u64,
}

impl Attachment {
    pub fn is_image(&self) -> bool {
        self.content_type.starts_with("image/")
    }

    pub fn is_video(&self) -> bool {
        self.content_type.starts_with("video/")
            || (matches!(self.content_type.as_str(), "" | "application/octet-stream")
                && self.filename.as_deref().is_some_and(|name| {
                    let name = name.to_ascii_lowercase();
                    [".mp4", ".mov", ".m4v", ".webm", ".mkv", ".3gp"]
                        .iter()
                        .any(|ext| name.ends_with(ext))
                }))
    }

    pub fn is_visual(&self) -> bool {
        self.is_image() || self.is_video()
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Incoming {
    pub thread: Thread,
    /// Signal's explicit parent only. Never copy a quoted body into another record.
    pub parent: Option<i64>,
    /// Only a Signal account identifier can witness a semantic bridge.
    #[serde(default)]
    pub parent_aci: Option<String>,
    pub expires: Option<i64>,
    pub delete: Option<i64>,
    /// Who typed it: own account for sync transcripts, the sender otherwise.
    pub sender: String,
    /// Account identifier from the envelope, independent of the delivery address.
    #[serde(default)]
    pub sender_aci: Option<String>,
    pub text: String,
    pub timestamp: i64,
    /// Display name Signal attached to the sender, if any. With phone number
    /// privacy the sender is a bare uuid, so this is all that makes a logged
    /// transcript readable.
    pub sender_name: Option<String>,
    /// True when this arrived as a sync transcript from another of our devices.
    pub from_own_device: bool,
    pub attachments: Vec<Attachment>,
    /// One recipient per mention in body order, using the same number/UUID
    /// preference as `sender`. A display name is not a recipient identifier.
    pub mentions: Vec<String>,
}

impl Incoming {
    /// Local cache and derived-link scope. A delivery number is not a
    /// durable identity: a reassigned number must not reuse the old scope.
    pub fn memory_scope(&self) -> Option<Thread> {
        match &self.thread {
            Thread::Dm(_) => self
                .sender_aci
                .as_deref()
                .filter(|s| is_aci(s))
                .map(|s| Thread::Dm(s.to_ascii_lowercase())),
            Thread::Group(id) if id.is_empty() => None,
            thread => Some(thread.clone()),
        }
    }
}

/// Pulls the one shape we care about out of an envelope: a Signal user sent text
/// somewhere we can reply. Receipts, typing, reactions and empty bodies yield None.
pub fn parse_envelope(env: &Value, account: &str) -> Option<Incoming> {
    let timestamp = env.get("timestamp").and_then(Value::as_i64).unwrap_or(0);

    if let Some(dm) = env.get("dataMessage") {
        if dm["viewOnce"] == true {
            return None;
        }
        let attachments = parse_attachments(dm.get("attachments"));
        // A photo or video without a caption is still a message.
        let (text, mentions) = message_and_mentions(dm);
        let delete = dm["remoteDelete"]["targetTimestamp"].as_i64();
        if text.is_empty() && attachments.is_empty() && delete.is_none() {
            return None;
        }
        // JSON null is Some(Value::Null), not None, so or_else on get() never
        // falls through: with phone number privacy sourceNumber is null and
        // this silently dropped every message until 2026-12-06.
        let sender = first_str(env, &["sourceNumber", "source", "sourceUuid"])?;
        let thread = match group_id(dm) {
            Some(id) => Thread::Group(id),
            None if !dm["groupInfo"].is_null() => return None,
            None => Thread::Dm(sender.clone()),
        };
        return Some(Incoming {
            thread,
            parent: parent(dm),
            parent_aci: parent_aci(dm),
            expires: expires(dm, timestamp),
            delete,
            sender,
            sender_aci: env["sourceUuid"]
                .as_str()
                .filter(|s| is_aci(s))
                .map(str::to_ascii_lowercase),
            sender_name: first_str(env, &["sourceName"]),
            text,
            timestamp: dm
                .get("timestamp")
                .and_then(Value::as_i64)
                .unwrap_or(timestamp),
            from_own_device: false,
            attachments,
            mentions,
        });
    }

    // A linked device sees our own outgoing messages as sent transcripts; that is
    // how Note-to-Self and anything typed on the phone reaches us.
    let sent = env.get("syncMessage")?.get("sentMessage")?;
    if sent["viewOnce"] == true {
        return None;
    }
    let attachments = parse_attachments(sent.get("attachments"));
    let (text, mentions) = message_and_mentions(sent);
    let delete = sent["remoteDelete"]["targetTimestamp"].as_i64();
    if text.is_empty() && attachments.is_empty() && delete.is_none() {
        return None;
    }
    let thread = match group_id(sent) {
        Some(id) => Thread::Group(id),
        None if !sent["groupInfo"].is_null() => return None,
        None => {
            let dest = first_str(
                sent,
                &["destinationNumber", "destination", "destinationUuid"],
            )
            .unwrap_or_default();
            if dest == account {
                Thread::SelfNote
            } else {
                Thread::Dm(dest.to_string())
            }
        }
    };
    Some(Incoming {
        thread,
        parent: parent(sent),
        parent_aci: parent_aci(sent),
        expires: expires(sent, timestamp),
        delete,
        sender: account.to_string(),
        sender_aci: None,
        sender_name: None,
        text,
        timestamp: sent
            .get("timestamp")
            .and_then(Value::as_i64)
            .unwrap_or(timestamp),
        from_own_device: true,
        attachments,
        mentions,
    })
}

pub fn is_aci(id: &str) -> bool {
    id.len() == 36
        && id != "00000000-0000-0000-0000-000000000000"
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn expires(dm: &Value, ts: i64) -> Option<i64> {
    let ttl = dm["expiresInSeconds"].as_i64().filter(|n| *n > 0)?;
    Some(
        dm["timestamp"]
            .as_i64()
            .unwrap_or(ts)
            .saturating_add(ttl.saturating_mul(1000)),
    )
}

fn parent(message: &Value) -> Option<i64> {
    message
        .get("quote")?
        .get("id")?
        .as_i64()
        .filter(|id| *id > 0)
}

fn parent_aci(message: &Value) -> Option<String> {
    parent(message)?;
    let q = &message["quote"];
    q["authorUuid"]
        .as_str()
        .or_else(|| q["author"].as_str())
        .filter(|s| is_aci(s))
        .map(str::to_ascii_lowercase)
}

/// The id becomes a path under the attachments directory, so anything that
/// could escape it is dropped rather than sanitised.
fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn parse_attachments(list: Option<&Value>) -> Vec<Attachment> {
    let Some(rows) = list.and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|a| {
            let file = Attachment {
                id: a["id"].as_str().filter(|id| safe_id(id)).map(str::to_owned),
                content_type: a
                    .get("contentType")
                    .and_then(Value::as_str)
                    .unwrap_or("application/octet-stream")
                    .to_ascii_lowercase(),
                filename: a
                    .get("filename")
                    .and_then(Value::as_str)
                    .filter(|f| !f.is_empty())
                    .map(str::to_string),
                size: a.get("size").and_then(Value::as_u64).unwrap_or(0),
            };
            (file.id.is_some() || file.is_visual()).then_some(file)
        })
        .collect()
}

/// Some signal-cli senders mark a literal "@Name" rather than sending
/// U+FFFC. Normalize only the ranges Signal actually marked, before trimming:
/// otherwise "@Name /help" goes to chat instead of the command dispatcher.
fn message_and_mentions(msg: &Value) -> (String, Vec<String>) {
    let raw = msg["message"].as_str().unwrap_or_default();
    let plain = || (raw.trim().to_owned(), Vec::new());
    let Some(rows) = msg["mentions"].as_array().filter(|v| !v.is_empty()) else {
        return plain();
    };
    let mut rows: Vec<_> = rows.iter().collect();
    rows.sort_by_key(|r| r["start"].as_u64());
    let body: Vec<_> = raw.encode_utf16().collect();
    let mut cursor = 0;
    let mut text = String::new();
    let mut ids = Vec::new();
    for row in rows {
        let offset = |key: &str| usize::try_from(row[key].as_u64()?).ok();
        let (Some(start), Some(len), Some(id)) = (
            offset("start"),
            offset("length"),
            row["uuid"]
                .as_str()
                .filter(|id| is_aci(id))
                .map(str::to_ascii_lowercase)
                .or_else(|| first_str(row, &["number", "uuid"])),
        ) else {
            return plain();
        };
        let Some(end) = start.checked_add(len) else {
            return plain();
        };
        let Some(prefix) = body
            .get(cursor..start)
            .and_then(|v| String::from_utf16(v).ok())
        else {
            return plain();
        };
        let Some(mark) = body
            .get(start..end)
            .and_then(|v| String::from_utf16(v).ok())
        else {
            return plain();
        };
        if prefix.contains('\u{fffc}')
            || !(mark == "\u{fffc}"
                || mark.starts_with('@')
                    && mark.len() > 1
                    && !mark.contains(['\n', '\r', '/', '!', '\u{fffc}']))
        {
            return plain();
        }
        text.push_str(&prefix);
        text.push('\u{fffc}');
        ids.push(id);
        cursor = end;
    }
    let Ok(tail) = String::from_utf16(&body[cursor..]) else {
        return plain();
    };
    text.push_str(&tail);
    (text.trim().to_owned(), ids)
}

/// Signal puts U+FFFC where a mention sits in the body, so the model would
/// otherwise be asked about an object replacement character.
/// Mentions put back as names, in order: Signal sends one `U+FFFC` placeholder
/// per mention and the mentions in order, so the i-th placeholder is the i-th
/// name. No offset arithmetic, which is just as well, because Signal's `start`
/// is in UTF-16 units.
///
/// `None` drops a leading address for dispatch. Inline mentions have to stay,
/// and deleting them was a real bug: "@Jerry, you came to confront me" reached
/// the model as ", you came to confront me", which in a room where several
/// people are talking reads as being addressed, and the model answered as
/// Jerry.
pub fn render_mentions(text: &str, names: &[Option<String>]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut nth = 0;
    for ch in text.chars() {
        if ch == '\u{FFFC}' {
            if let Some(Some(name)) = names.get(nth) {
                out.push('@');
                out.push_str(name);
            }
            nth += 1;
            continue;
        }
        out.push(ch);
    }
    collapse(&out)
}

/// Runs of spaces left behind by a dropped placeholder.
fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = false;
    for ch in text.chars() {
        let space = ch == ' ' || ch == '\t';
        if space && last_space {
            continue;
        }
        last_space = space;
        out.push(ch);
    }
    out.trim().to_string()
}

pub fn strip_mentions(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = false;
    for ch in text.chars() {
        if ch == '\u{FFFC}' {
            continue;
        }
        let space = ch == ' ' || ch == '\t';
        if space && last_space {
            continue;
        }
        last_space = space;
        out.push(ch);
    }
    out.trim().to_string()
}

/// First key that holds a non-empty string. Skips JSON nulls, which is the
/// whole point: Signal sends null rather than omitting a field.
fn first_str(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|k| v.get(*k))
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_string)
}

fn group_id(msg: &Value) -> Option<String> {
    msg.get("groupInfo")?
        .get("groupId")?
        .as_str()
        .filter(|id| !id.is_empty() && *id != crate::persona::EVERY_ROOM)
        .map(str::to_string)
}

/// The message a reply hangs off: its timestamp, who wrote it, and what it said.
pub struct Quote<'a> {
    pub timestamp: i64,
    pub author: &'a str,
    pub text: &'a str,
}

pub struct Api<'a> {
    pub rpc: &'a mut Rpc,
    pub account: String,
}

impl Api<'_> {
    fn target(&self, thread: &Thread) -> Value {
        match thread {
            Thread::Group(id) => json!({"groupId": id}),
            Thread::SelfNote => json!({"recipient": [self.account.clone()]}),
            Thread::Dm(who) => json!({"recipient": [who.clone()]}),
        }
    }

    /// A message with a file attached, by path, because that is how signal-cli
    /// takes them. The caller writes the file somewhere the daemon can read and
    /// deletes it afterwards: nothing here keeps it.
    pub fn send_file(&mut self, thread: &Thread, text: &str, path: &str) -> Result<i64, String> {
        let mut params = self.target(thread);
        params["message"] = Value::String(text.to_string());
        params["attachments"] = json!([path]);
        let res = self.rpc.call("send", params)?;
        Ok(res.get("timestamp").and_then(Value::as_i64).unwrap_or(0))
    }

    /// Somebody's profile picture, or a group's, as signal-cli has it. Comes
    /// back base64 in `data`, or as a bare string on older daemons.
    ///
    /// Nothing is written to disk: the bytes go straight to the vision model.
    /// A profile picture is the one thing about a person that Signal hands to
    /// everyone they talk to, which is why asking for it is reasonable, and the
    /// caller still decides whose it is allowed to be.
    pub fn avatar(
        &mut self,
        profile: Option<&str>,
        group: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        let params = match (profile, group) {
            (Some(p), _) => json!({"profile": p}),
            (None, Some(g)) => json!({"groupId": g}),
            (None, None) => return Err("nobody to look up".into()),
        };
        let res = self.rpc.call("getAvatar", params)?;
        let data = res
            .get("data")
            .and_then(Value::as_str)
            .or_else(|| res.as_str())
            .ok_or("no picture in the reply")?;
        crate::base64::decode(data)
    }

    /// The account's "about" line, and optionally the emoji beside it. A
    /// deliberate command for the same reason as the name: it is what everyone
    /// the account has messaged sees.
    pub fn set_about(&mut self, about: &str, emoji: Option<&str>) -> Result<(), String> {
        let mut params = json!({"about": about.trim()});
        if let Some(e) = emoji.map(str::trim).filter(|e| !e.is_empty()) {
            params["aboutEmoji"] = Value::String(e.to_string());
        }
        self.rpc.call("updateProfile", params).map(|_| ())
    }

    /// The account's profile name. Only ever from a deliberate command: a card
    /// does not get to decide who owns the number, and this is also the way
    /// back from one that did.
    pub fn set_name(&mut self, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("no name given".into());
        }
        self.rpc
            .call("updateProfile", json!({"givenName": name}))
            .map(|_| ())
    }

    /// The account's profile picture, from a file signal-cli can read. The
    /// profile name is deliberately left alone: the account has a name somebody
    /// chose, and a card is about a voice rather than about who owns the number.
    pub fn set_avatar(&mut self, path: &str) -> Result<(), String> {
        let path = path.trim();
        if path.is_empty() {
            return Err("no avatar path".into());
        }
        self.rpc
            .call("updateProfile", json!({"avatar": path}))
            .map(|_| ())
    }

    /// Returns the sent timestamp, which also identifies the sync transcript
    /// our own other devices will see.
    pub fn send(&mut self, thread: &Thread, text: &str) -> Result<i64, String> {
        let mut params = self.target(thread);
        params["message"] = Value::String(text.to_string());
        let res = self.rpc.call("send", params)?;
        Ok(res.get("timestamp").and_then(Value::as_i64).unwrap_or(0))
    }

    /// The same, as a reply hanging off the message being answered, so a busy
    /// group keeps the question and the answer together. `quote.text` is what
    /// clients show in the quoted strip, which is why the original text goes
    /// back out with it.
    pub fn reply(&mut self, thread: &Thread, text: &str, quote: &Quote<'_>) -> Result<i64, String> {
        let mut params = self.target(thread);
        params["message"] = Value::String(text.to_string());
        params["quoteTimestamp"] = Value::from(quote.timestamp);
        params["quoteAuthor"] = Value::String(quote.author.to_string());
        params["quoteMessage"] = Value::String(quote.text.to_string());
        let res = self.rpc.call("send", params)?;
        Ok(res.get("timestamp").and_then(Value::as_i64).unwrap_or(0))
    }

    /// Best effort: signal-cli expires the indicator after ~15s, so a slow
    /// generation will show as idle before the reply lands.
    pub fn typing(&mut self, thread: &Thread, stop: bool) {
        let mut params = self.target(thread);
        if stop {
            params["stop"] = Value::Bool(true);
        }
        if let Err(e) = self.rpc.call("sendTyping", params) {
            eprintln!("[chai] typing: {e}");
        }
    }

    pub fn read_receipt(&mut self, to: &str, timestamp: i64) {
        let params = json!({"recipient": to, "targetTimestamp": timestamp, "type": "read"});
        if let Err(e) = self.rpc.call("sendReceipt", params) {
            eprintln!("[chai] receipt: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ME: &str = "+420111222333";

    #[test]
    fn group_message_from_a_stranger() {
        let env = json!({
            "sourceNumber": "+420999888777",
            "timestamp": 1i64,
            "dataMessage": {"message": "chai ping", "groupInfo": {"groupId": "Z3JvdXA="}}
        });
        let inc = parse_envelope(&env, ME).unwrap();
        assert_eq!(inc.thread, Thread::Group("Z3JvdXA=".into()));
        assert_eq!(inc.sender, "+420999888777");
        assert!(!inc.from_own_device);
    }

    #[test]
    fn own_group_message_arrives_as_a_transcript() {
        let env = json!({
            "sourceNumber": ME,
            "timestamp": 2i64,
            "syncMessage": {"sentMessage": {
                "timestamp": 2i64, "message": "chai ping",
                "groupInfo": {"groupId": "Z3JvdXA="}
            }}
        });
        let inc = parse_envelope(&env, ME).unwrap();
        assert_eq!(inc.thread, Thread::Group("Z3JvdXA=".into()));
        assert!(inc.from_own_device);
    }

    #[test]
    fn own_dm_to_someone_else_is_not_note_to_self() {
        let env = json!({
            "timestamp": 3i64,
            "syncMessage": {"sentMessage": {
                "destinationNumber": "+420999888777", "timestamp": 3i64, "message": "see you at six"
            }}
        });
        let inc = parse_envelope(&env, ME).unwrap();
        assert_eq!(inc.thread, Thread::Dm("+420999888777".into()));
    }

    /// The shape Signal actually sends once phone number privacy is on.
    #[test]
    fn uuid_only_sender_with_null_number() {
        let env = json!({
            "source": "9f1c2d3e-4a5b-6c7d-8e9f-0a1b2c3d4e5f",
            "sourceNumber": Value::Null,
            "sourceUuid": "9f1c2d3e-4a5b-6c7d-8e9f-0a1b2c3d4e5f",
            "sourceName": "Jerry",
            "timestamp": 10i64,
            "dataMessage": {"timestamp": 10i64, "message": "Boom"}
        });
        let inc = parse_envelope(&env, ME).expect("a null sourceNumber must not drop the message");
        assert_eq!(inc.sender, "9f1c2d3e-4a5b-6c7d-8e9f-0a1b2c3d4e5f");
        assert_eq!(inc.sender_name.as_deref(), Some("Jerry"));
        assert_eq!(
            inc.thread,
            Thread::Dm("9f1c2d3e-4a5b-6c7d-8e9f-0a1b2c3d4e5f".into())
        );
    }

    #[test]
    fn quote_identity_and_cache_scope_come_from_aci_only() {
        let a = "00000000-0000-4000-8000-000000000001";
        let b = "00000000-0000-4000-8000-000000000002";
        let mut env = json!({"sourceNumber":"+12345","sourceUuid":a,"timestamp":2,
            "dataMessage":{"message":"hello","quote":{"id":1,"authorUuid":b,"authorNumber":"+12345","text":"old body"}}});
        let m = parse_envelope(&env, ME).unwrap();
        assert_eq!(m.parent_aci.as_deref(), Some(b));
        assert_eq!(m.memory_scope(), Some(Thread::Dm(a.into())));
        assert!(!serde_json::to_string(&m).unwrap().contains("old body"));
        env["sourceUuid"] = Value::Null;
        env["dataMessage"]["quote"]["authorUuid"] = Value::Null;
        let m = parse_envelope(&env, ME).unwrap();
        assert!(m.parent_aci.is_none() && m.memory_scope().is_none());
    }

    #[test]
    fn note_to_self_with_a_null_destination_number() {
        let env = json!({
            "timestamp": 11i64,
            "syncMessage": {"sentMessage": {
                "destinationNumber": Value::Null,
                "destination": ME,
                "timestamp": 11i64,
                "message": "note"
            }}
        });
        assert_eq!(parse_envelope(&env, ME).unwrap().thread, Thread::SelfNote);
    }

    #[test]
    fn mentions_come_back_as_names_in_order() {
        let text = "\u{FFFC} is right about \u{FFFC}, as usual";
        let names = [None, Some("Jerry".to_string())];
        assert_eq!(
            render_mentions(text, &names),
            "is right about @Jerry, as usual",
            "the bot's own mention is the address; everybody else's is content"
        );
        // more placeholders than names: the extras go rather than panic
        assert_eq!(
            render_mentions("\u{FFFC} and \u{FFFC}", &[Some("A".into())]),
            "@A and"
        );
        assert_eq!(render_mentions("no mentions here", &[]), "no mentions here");
    }

    #[test]
    fn authenticated_tag_wins_over_a_stale_number_and_bad_groups_never_become_dms() {
        let other = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let mut env = json!({"sourceNumber":"+15551000001","timestamp":4,
            "dataMessage":{"message":"\u{fffc} /reset","groupInfo":{"groupId":"room"},
            "mentions":[{"number":ME,"uuid":other,"start":0,"length":1}]}
        });
        assert_eq!(parse_envelope(&env, ME).unwrap().mentions, [other]);
        for id in ["*", ""] {
            env["dataMessage"]["groupInfo"]["groupId"] = json!(id);
            assert!(parse_envelope(&env, ME).is_none());
        }
    }

    #[test]
    fn mentions_are_collected_and_stripped() {
        let env = json!({
            "sourceNumber": "+420999888777",
            "timestamp": 4i64,
            "dataMessage": {
                "message": "\u{FFFC} what time is it",
                "groupInfo": {"groupId": "Z3JvdXA="},
                "mentions": [{"name": ME, "number": ME, "uuid": "abc-123", "start": 0, "length": 1}]
            }
        });
        let inc = parse_envelope(&env, ME).unwrap();
        assert_eq!(inc.mentions, [ME]);
        assert_eq!(strip_mentions(&inc.text), "what time is it");

        // no mentions key at all is the common case
        let env = json!({
            "sourceNumber": "+420999888777",
            "timestamp": 5i64,
            "dataMessage": {"message": "chai ping", "groupInfo": {"groupId": "Z3JvdXA="}}
        });
        assert!(parse_envelope(&env, ME).unwrap().mentions.is_empty());
    }

    #[test]
    fn ranged_names_do_not_shift_the_next_recipient_or_make_typed_names_commands() {
        let mut m = json!({"message":"  😀 @Alex and \u{fffc} /help",
            "mentions":[{"uuid":"second","start":15,"length":1},
                        {"uuid":"first","number":ME,"name":ME,"start":5,"length":5}]});
        let (text, ids) = message_and_mentions(&m);
        assert_eq!(ids, [ME, "second"]);
        assert_eq!(
            render_mentions(&text, &[None, Some("Rin".into())]),
            "😀 and @Rin /help"
        );
        m["mentions"][0]["start"] = json!(3); // halfway through the emoji
        assert!(message_and_mentions(&m).1.is_empty());
        let plain = json!({"message":"@Alex /help"});
        assert_eq!(message_and_mentions(&plain), ("@Alex /help".into(), vec![]));
    }

    /// Quoting a message that mentioned the bot is not addressing the bot.
    /// signal-bot-crawly had to special-case this because it scans the envelope
    /// as text; structured access gets it right, and this pins it down.
    #[test]
    fn a_mention_inside_a_quote_is_not_a_mention() {
        let env = json!({
            "sourceNumber": "+420999888777",
            "timestamp": 12i64,
            "dataMessage": {
                "timestamp": 12i64,
                "message": "what he said",
                "groupInfo": {"groupId": "Z3JvdXA="},
                "quote": {
                    "id": 1i64,
                    "text": "\u{FFFC} ping",
                    "mentions": [{"number": ME, "start": 0, "length": 1}]
                }
            }
        });
        assert!(
            parse_envelope(&env, ME).unwrap().mentions.is_empty(),
            "only the reply's own mentions address the bot"
        );

        // The reply's own mention still counts, quote or no quote.
        let env = json!({
            "sourceNumber": "+420999888777",
            "timestamp": 13i64,
            "dataMessage": {
                "timestamp": 13i64,
                "message": "\u{FFFC} is that true?",
                "groupInfo": {"groupId": "Z3JvdXA="},
                "quote": {"id": 1i64, "text": "the moon is cheese", "mentions": []},
                "mentions": [{"number": ME, "start": 0, "length": 1}]
            }
        });
        assert_eq!(
            parse_envelope(&env, ME).unwrap().mentions,
            vec![ME.to_string()]
        );
    }

    #[test]
    fn stripping_keeps_the_rest_intact() {
        assert_eq!(strip_mentions("hello"), "hello");
        assert_eq!(strip_mentions("\u{FFFC}hello"), "hello");
        assert_eq!(
            strip_mentions("ask \u{FFFC} about trams"),
            "ask about trams"
        );
        assert_eq!(strip_mentions("line one\nline two"), "line one\nline two");
    }

    #[test]
    fn a_picture_with_no_caption_is_still_a_message() {
        let env = json!({
            "sourceNumber": "+420999888777",
            "timestamp": 20i64,
            "dataMessage": {
                "timestamp": 20i64,
                "message": Value::Null,
                "attachments": [{
                    "id": "aBc-1_2.jpg", "contentType": "image/jpeg",
                    "filename": "cat.jpg", "size": 12345u64
                }]
            }
        });
        let inc = parse_envelope(&env, ME).expect("a caption-less picture must not be dropped");
        assert_eq!(inc.text, "");
        assert_eq!(inc.attachments.len(), 1);
        assert!(inc.attachments[0].is_image());
        assert_eq!(inc.attachments[0].filename.as_deref(), Some("cat.jpg"));
    }

    /// Unavailable media retain their type but never a path. Unusable
    /// non-visual attachments are dropped altogether.
    #[test]
    fn hostile_attachment_ids_are_dropped() {
        for id in [
            "../../etc/passwd",
            "/etc/passwd",
            ".hidden",
            "",
            "a/b",
            "x\u{0}y",
        ] {
            let env = json!({
                "sourceNumber": "+420999888777",
                "timestamp": 21i64,
                "dataMessage": {
                    "timestamp": 21i64, "message": "look",
                    "attachments": [{"id": id, "contentType": "image/png", "size": 1u64},
                                    {"id": id, "contentType": "text/plain"}]
                }
            });
            let inc = parse_envelope(&env, ME).unwrap();
            assert_eq!(inc.attachments.len(), 1);
            assert!(inc.attachments[0].is_image());
            assert_eq!(inc.attachments[0].id, None);
        }
    }

    #[test]
    fn captionless_undownloaded_clips_survive_but_view_once_does_not() {
        let mut env = json!({"sourceUuid":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
        "timestamp":21,"dataMessage":{"attachments":[
            {"id":null,"contentType":"Video/MP4"},
            {"filename":"clip.WEBM","contentType":"application/octet-stream"}
        ]}});
        let inc = parse_envelope(&env, ME).unwrap();
        assert_eq!(inc.attachments.len(), 2);
        assert!(
            inc.attachments
                .iter()
                .all(|a| a.id.is_none() && a.is_video() && !a.is_image())
        );
        env["dataMessage"]["viewOnce"] = json!(true);
        assert!(parse_envelope(&env, ME).is_none());
    }

    #[test]
    fn a_voice_note_is_not_an_image() {
        let env = json!({
            "sourceNumber": "+420999888777",
            "timestamp": 22i64,
            "dataMessage": {
                "timestamp": 22i64, "message": "",
                "attachments": [{"id": "snd1", "contentType": "audio/aac", "size": 999u64}]
            }
        });
        let inc = parse_envelope(&env, ME).unwrap();
        assert_eq!(inc.attachments.len(), 1);
        assert!(!inc.attachments[0].is_image());
    }

    #[test]
    fn nothing_to_answer() {
        for env in [
            json!({"receiptMessage": {"when": 1i64, "isRead": true}}),
            json!({"typingMessage": {"action": "STARTED"}}),
            json!({"dataMessage": {"reaction": {"emoji": "\u{1F431}"}}}),
            json!({"dataMessage": {"message": "   "}}),
            json!({"dataMessage": {"message": "", "attachments": []}}),
            json!({"syncMessage": {"readMessages": []}}),
        ] {
            assert!(parse_envelope(&env, ME).is_none(), "should ignore {env}");
        }
    }
}
