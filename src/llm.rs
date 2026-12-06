use crate::config::{Example, Llm as LlmCfg};
use crate::http::post_json;
use serde_json::{Value, json};
use std::time::Duration;

pub struct Llm<'a> {
    cfg: &'a LlmCfg,
}

#[derive(Debug, Clone)]
pub struct Turn {
    pub role: &'static str,
    pub content: String,
}

impl<'a> Llm<'a> {
    pub fn new(cfg: &'a LlmCfg) -> Self {
        Self { cfg }
    }

    /// Returns the served model id, so a misconfigured port fails at startup
    /// rather than on the first message.
    pub fn probe(&self) -> Result<String, String> {
        let body = crate::http::get(
            &format!("{}/v1/models", self.cfg.url),
            Duration::from_secs(5),
        )?;
        // Lenient: the probe must not be the thing that stops a working bot.
        let json = &body[body.find('{').unwrap_or(0)..];
        let v: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        Ok(v["data"][0]["id"].as_str().unwrap_or("unknown").to_string())
    }

    /// A one-shot with the task system prompt and task temperature, for work
    /// that wants an answer rather than a voice.
    pub fn task(&self, user: &str) -> Result<String, String> {
        // No examples: a task wants the job done, not a voice imitated.
        self.complete(
            &self.cfg.task_system,
            &[],
            &[],
            user,
            Some(self.cfg.task_temperature),
        )
    }

    pub fn chat(&self, history: &[Turn], user: &str) -> Result<String, String> {
        self.complete(&self.cfg.system, &self.cfg.examples, history, user, None)
    }

    fn complete(
        &self,
        system: &str,
        examples: &[Example],
        history: &[Turn],
        user: &str,
        temperature: Option<f32>,
    ) -> Result<String, String> {
        let messages = messages(system, examples, history, user);

        let mut req = json!({
            "model": self.cfg.model,
            "messages": messages,
            "max_tokens": self.cfg.max_tokens,
            "temperature": temperature.unwrap_or(self.cfg.temperature),
            "top_p": self.cfg.top_p,
            "top_k": self.cfg.top_k,
            "min_p": self.cfg.min_p,
            "repeat_penalty": self.cfg.repeat_penalty,
            "repeat_last_n": self.cfg.repeat_last_n,
            "presence_penalty": self.cfg.presence_penalty,
            "frequency_penalty": self.cfg.frequency_penalty,
            "stream": false,
        });
        if self.cfg.dry_multiplier > 0.0 {
            // base and allowed_length are llama.cpp's own defaults; only the
            // multiplier is worth a config knob.
            req["dry_multiplier"] = json!(self.cfg.dry_multiplier);
            req["dry_base"] = json!(1.75);
            req["dry_allowed_length"] = json!(2);
        }
        if !self.cfg.enable_thinking {
            req["chat_template_kwargs"] = json!({"enable_thinking": false});
        }

        let body = post_json(
            &format!("{}/v1/chat/completions", self.cfg.url),
            &serde_json::to_string(&req).map_err(|e| e.to_string())?,
            Duration::from_secs(self.cfg.timeout_secs),
        )?;
        let v: Value = serde_json::from_str(&body).map_err(|e| format!("bad reply: {e}"))?;
        let text = v["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| format!("no content in reply: {}", &body[..body.len().min(300)]))?;
        let out = strip_thinking(text);
        if out.is_empty() {
            return Err("model returned only a thinking trace; raise max_tokens".into());
        }
        Ok(out)
    }
}

/// System prompt, then the demonstrations, then the thread, then the question.
/// Examples go before history so the oldest thing the model sees is the register
/// it should copy, and so trimming history never drops them.
pub fn messages(
    system: &str,
    examples: &[Example],
    history: &[Turn],
    user: &str,
) -> Vec<Value> {
    let mut out = vec![json!({"role": "system", "content": system})];
    for e in examples {
        out.push(json!({"role": "user", "content": e.user}));
        out.push(json!({"role": "assistant", "content": e.reply}));
    }
    for t in history {
        out.push(json!({"role": t.role, "content": t.content}));
    }
    out.push(json!({"role": "user", "content": user}));
    out
}

/// Models that ignore enable_thinking still emit the block inline.
pub fn strip_thinking(text: &str) -> String {
    let mut s = text;
    for (open, close) in [("<think>", "</think>"), ("<reasoning>", "</reasoning>")] {
        if let (Some(a), Some(b)) = (s.find(open), s.find(close))
            && a < b
        {
            return s[b + close.len()..].trim().to_string();
        }
        // An unterminated block means the budget ran out mid-thought.
        if let Some(a) = s.find(open) {
            s = &s[..a];
        }
    }
    s.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::{Example, Turn, messages, strip_thinking};

    #[test]
    fn examples_come_before_history_as_real_turns() {
        let ex = [
            Example { user: "*cuddles*".into(), reply: "Mrrp. Warm.".into() },
            Example { user: "what is 2+2".into(), reply: "Four.".into() },
        ];
        let history = [Turn { role: "user", content: "earlier".into() }];
        let m = messages("be a cat", &ex, &history, "now");

        let roles: Vec<&str> = m.iter().map(|v| v["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "user", "assistant", "user", "user"]);
        assert_eq!(m[1]["content"], "*cuddles*");
        assert_eq!(m[2]["content"], "Mrrp. Warm.");
        // history after the demonstrations, the live question last
        assert_eq!(m[5]["content"], "earlier");
        assert_eq!(m[6]["content"], "now");

        // no examples configured is the old shape exactly
        let plain = messages("be a cat", &[], &history, "now");
        assert_eq!(plain.len(), 3);
    }

    #[test]
    fn thinking_blocks() {
        assert_eq!(strip_thinking("<think>hmm</think>  answer"), "answer");
        assert_eq!(strip_thinking("answer"), "answer");
        // budget ran out mid-thought: nothing usable, caller turns this into an error
        assert_eq!(strip_thinking("<think>hmm and also"), "");
        assert_eq!(strip_thinking("a <think>b</think> c"), "c");
    }
}
