use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

/// Newline-delimited JSON-RPC 2.0 against a signal-cli daemon socket.
/// Responses and notifications share the stream, so calls drain notifications
/// into a queue instead of dropping them.
pub struct Rpc {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    pending: VecDeque<Value>,
    /// Replies read by whichever thread happened to be reading. With two
    /// threads sharing the connection, a poll for notifications will see
    /// another thread's response, and discarding it would hang that thread.
    replies: VecDeque<Value>,
    next_id: u64,
}

impl Rpc {
    pub fn connect(socket: &Path) -> std::io::Result<Self> {
        let stream = UnixStream::connect(socket)?;
        Ok(Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
            pending: VecDeque::new(),
            replies: VecDeque::new(),
            next_id: 1,
        })
    }

    /// A read timeout turns the blocking read into a tick, so a caller can
    /// hold the connection briefly and let another thread have it.
    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.reader.get_ref().set_read_timeout(timeout)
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
            // Another thread may already have read it off the socket.
            if let Some(i) = self
                .replies
                .iter()
                .position(|m| m.get("id").and_then(Value::as_u64) == Some(id))
            {
                let msg = self.replies.remove(i).expect("index just found");
                return Self::result_of(method, &msg);
            }
            // A timeout is not an answer: keep waiting for this call's reply.
            let Some(msg) = self.read_line()? else {
                continue;
            };
            match msg.get("id").and_then(Value::as_u64) {
                Some(got) if got == id => return Self::result_of(method, &msg),
                Some(_) => self.replies.push_back(msg),
                None if msg.get("method").is_some() => self.pending.push_back(msg),
                None => {}
            }
        }
    }

    fn result_of(method: &str, msg: &Value) -> Result<Value, String> {
        if msg.get("error").is_some() {
            return Err(format!("{method}: daemon refused request"));
        }
        Ok(msg.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Also inspect notifications queued by an interleaved RPC response
    /// before releasing a quote or digest derived from earlier records.
    pub fn pending_any(&self, test: impl FnMut(&Value) -> bool) -> bool {
        self.pending.iter().any(test)
    }

    /// Blocks until signal-cli pushes the next notification.
    pub fn next_notification(&mut self) -> Result<Value, String> {
        loop {
            if let Some(msg) = self.poll_notification()? {
                return Ok(msg);
            }
        }
    }

    /// One notification if one is waiting, None if the read timed out. With no
    /// timeout set this blocks, so it behaves like next_notification.
    pub fn poll_notification(&mut self) -> Result<Option<Value>, String> {
        if let Some(msg) = self.pending.pop_front() {
            return Ok(Some(msg));
        }
        let Some(msg) = self.read_line()? else {
            return Ok(None);
        };
        if msg.get("method").is_some() {
            return Ok(Some(msg));
        }
        // A response another thread is waiting for. Kept, bounded: an answer
        // nobody claims within a few hundred lines is not coming.
        self.replies.push_back(msg);
        while self.replies.len() > 256 {
            self.replies.pop_front();
        }
        Ok(None)
    }

    /// None when the read timed out, which is a tick rather than an error.
    fn read_line(&mut self) -> Result<Option<Value>, String> {
        let mut buf = String::new();
        match self.reader.read_line(&mut buf) {
            Ok(0) => Err("signal-cli closed the socket".into()),
            Ok(_) => serde_json::from_str(buf.trim())
                .map(Some)
                .map_err(|_| "invalid signal-cli response".to_string()),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(format!("read: {e}")),
        }
    }
}
