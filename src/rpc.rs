use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

/// Newline-delimited JSON-RPC 2.0 against a signal-cli daemon socket.
/// Responses and notifications share the stream, so calls drain notifications
/// into a queue instead of dropping them.
pub struct Rpc {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    pending: VecDeque<Value>,
    next_id: u64,
}

impl Rpc {
    pub fn connect(socket: &Path) -> std::io::Result<Self> {
        let stream = UnixStream::connect(socket)?;
        Ok(Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
            pending: VecDeque::new(),
            next_id: 1,
        })
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({"jsonrpc": "2.0", "method": method, "params": params, "id": id});
        let mut line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .map_err(|e| format!("write {method}: {e}"))?;
        self.writer.flush().map_err(|e| e.to_string())?;

        loop {
            let msg = self.read_line()?;
            if msg.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = msg.get("error") {
                    return Err(format!("{method}: {err}"));
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
            if msg.get("method").is_some() {
                self.pending.push_back(msg);
            }
        }
    }

    /// Blocks until signal-cli pushes the next notification.
    pub fn next_notification(&mut self) -> Result<Value, String> {
        loop {
            if let Some(msg) = self.pending.pop_front() {
                return Ok(msg);
            }
            let msg = self.read_line()?;
            if msg.get("method").is_some() {
                return Ok(msg);
            }
        }
    }

    fn read_line(&mut self) -> Result<Value, String> {
        let mut buf = String::new();
        match self.reader.read_line(&mut buf) {
            Ok(0) => Err("signal-cli closed the socket".into()),
            Ok(_) => serde_json::from_str(buf.trim()).map_err(|e| format!("bad json: {e}: {buf}")),
            Err(e) => Err(format!("read: {e}")),
        }
    }
}
