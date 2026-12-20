//! Prometheus text-format counters, served on their own port.
//!
//! Label values are `&'static str` on purpose. Message text, sender ids and
//! group names are never static, so the type system is what keeps conversation
//! content out of an endpoint that a monitoring host scrapes and keeps forever.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Desc {
    name: &'static str,
    kind: &'static str,
    help: &'static str,
}

/// Every series the bot emits, with the type Prometheus needs to read it.
/// A name missing here still gets exported, untyped, rather than dropped.
const DESCS: &[Desc] = &[
    Desc {
        name: "chai_build_info",
        kind: "gauge",
        help: "Always 1, labelled with the running version",
    },
    Desc {
        name: "chai_uptime_seconds",
        kind: "gauge",
        help: "Seconds since this process started",
    },
    Desc {
        name: "chai_messages_total",
        kind: "counter",
        help: "Envelopes parsed, by what the accept rules did with them",
    },
    Desc {
        name: "chai_declined_total",
        kind: "counter",
        help: "Messages not answered, by which rule declined them",
    },
    Desc {
        name: "chai_commands_total",
        kind: "counter",
        help: "Slash commands dispatched, by canonical name",
    },
    Desc {
        name: "chai_replies_total",
        kind: "counter",
        help: "Messages sent back, by path",
    },
    Desc {
        name: "chai_errors_total",
        kind: "counter",
        help: "Failures, by the stage that failed",
    },
    Desc {
        name: "chai_llm_requests_total",
        kind: "counter",
        help: "Completion requests, by kind of call",
    },
    Desc {
        name: "chai_llm_tokens_total",
        kind: "counter",
        help: "Tokens reported by the backend, by call kind and direction",
    },
    Desc {
        name: "chai_llm_seconds_total",
        kind: "counter",
        help: "Wall time inside completion calls, by kind",
    },
    Desc {
        name: "chai_llm_tokens_per_second",
        kind: "gauge",
        help: "Decode rate the backend reported for the most recent call",
    },
    Desc {
        name: "chai_personas",
        kind: "gauge",
        help: "Personas stored on disk, across all groups",
    },
    Desc {
        name: "chai_persona_revisions_total",
        kind: "counter",
        help: "Persona revisions done while the worker was idle",
    },
    Desc {
        name: "chai_history_cuts_total",
        kind: "counter",
        help: "Times a thread's history was cut back to half its limits",
    },
    Desc {
        name: "chai_catchphrase_offers_total",
        kind: "counter",
        help: "Replies that were offered one of the card's catchphrases",
    },
    Desc {
        name: "chai_catchphrase_uses_total",
        kind: "counter",
        help: "Replies that used a catchphrase, offered or not",
    },
    Desc {
        name: "chai_queue_waiting",
        kind: "gauge",
        help: "Messages queued behind the one being answered",
    },
    Desc {
        name: "chai_queue_dropped_total",
        kind: "counter",
        help: "Messages logged but not answered, because eight or more were waiting",
    },
    Desc {
        name: "chai_queue_overflow_total",
        kind: "counter",
        help: "Messages dropped outright, unlogged, because the queue hit its hard limit",
    },
    Desc {
        name: "chai_staying_threads",
        kind: "gauge",
        help: "Threads currently answered without being named",
    },
    Desc {
        name: "chai_load1",
        kind: "gauge",
        help: "Host one-minute load average",
    },
    Desc {
        name: "chai_resident_bytes",
        kind: "gauge",
        help: "Resident set size of this process",
    },
    Desc {
        name: "chai_cpu_celsius",
        kind: "gauge",
        help: "Warmest thermal zone the kernel exposes",
    },
];

pub struct Metrics {
    started: Instant,
    series: Mutex<BTreeMap<(&'static str, String), f64>>,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics {
    pub fn new() -> Self {
        let m = Self {
            started: Instant::now(),
            series: Mutex::new(BTreeMap::new()),
        };
        m.set(
            "chai_build_info",
            &[("version", env!("CARGO_PKG_VERSION"))],
            1.0,
        );
        m
    }

    pub fn incr(&self, name: &'static str, labels: &[(&'static str, &'static str)]) {
        self.add(name, labels, 1.0);
    }

    pub fn add(&self, name: &'static str, labels: &[(&'static str, &'static str)], by: f64) {
        debug_assert!(described(name), "undescribed metric {name}");
        *self
            .series
            .lock()
            .expect("metrics lock")
            .entry((name, render_labels(labels)))
            .or_insert(0.0) += by;
    }

    pub fn set(&self, name: &'static str, labels: &[(&'static str, &'static str)], v: f64) {
        debug_assert!(described(name), "undescribed metric {name}");
        self.series
            .lock()
            .expect("metrics lock")
            .insert((name, render_labels(labels)), v);
    }

    pub fn render(&self) -> String {
        let mut series = self.series.lock().expect("metrics lock").clone();
        series.insert(
            ("chai_uptime_seconds", String::new()),
            self.started.elapsed().as_secs_f64(),
        );
        for (name, value) in device() {
            series.insert((name, String::new()), value);
        }

        let mut out = String::new();
        for d in DESCS {
            let mut wrote_header = false;
            for ((name, labels), value) in series.iter().filter(|((n, _), _)| *n == d.name) {
                if !wrote_header {
                    let _ = writeln!(out, "# HELP {} {}", d.name, d.help);
                    let _ = writeln!(out, "# TYPE {} {}", d.name, d.kind);
                    wrote_header = true;
                }
                let _ = writeln!(out, "{name}{labels} {value}");
            }
        }
        // Anything added without a Desc, so a new counter is visible before it
        // is documented rather than silently absent.
        for ((name, labels), value) in series.iter().filter(|((n, _), _)| !described(n)) {
            let _ = writeln!(out, "{name}{labels} {value}");
        }
        out
    }
}

/// Whether a metric has its HELP and TYPE lines. Public so a test can hold
/// every call site to it.
pub fn described(name: &str) -> bool {
    DESCS.iter().any(|d| d.name == name)
}

fn render_labels(labels: &[(&'static str, &'static str)]) -> String {
    if labels.is_empty() {
        return String::new();
    }
    let mut out = String::from("{");
    for (i, (k, v)) in labels.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{k}=\"{v}\"");
    }
    out.push('}');
    out
}

/// The cheap host numbers, read at scrape time. Everything else a machine is
/// worth watching for belongs to node_exporter, which already does it better.
fn device() -> Vec<(&'static str, f64)> {
    let mut out = Vec::new();
    if let Ok(s) = std::fs::read_to_string("/proc/loadavg")
        && let Some(v) = s.split_whitespace().next().and_then(|f| f.parse().ok())
    {
        out.push(("chai_load1", v));
    }
    // statm field 2 is resident pages. 4096 is the page size everywhere this
    // runs; a machine with another one reports a wrong multiple, not garbage.
    if let Ok(s) = std::fs::read_to_string("/proc/self/statm")
        && let Some(pages) = s
            .split_whitespace()
            .nth(1)
            .and_then(|f| f.parse::<f64>().ok())
    {
        out.push(("chai_resident_bytes", pages * 4096.0));
    }
    if let Some(c) = warmest_zone() {
        out.push(("chai_cpu_celsius", c));
    }
    out
}

/// Warmest zone rather than zone0, which on this laptop is the ACPI reading and
/// stays ten degrees below the package while a model decodes.
fn warmest_zone() -> Option<f64> {
    let dir = std::fs::read_dir("/sys/class/thermal").ok()?;
    let mut best: Option<f64> = None;
    for entry in dir.flatten() {
        let path = entry.path();
        if !path
            .file_name()?
            .to_string_lossy()
            .starts_with("thermal_zone")
        {
            continue;
        }
        if let Ok(s) = std::fs::read_to_string(path.join("temp"))
            && let Ok(milli) = s.trim().parse::<f64>()
        {
            let c = milli / 1000.0;
            // Some zones report 0 or absurd constants when unsupported.
            if (1.0..=125.0).contains(&c) && best.is_none_or(|b| c > b) {
                best = Some(c);
            }
        }
    }
    best
}

/// Binds now, so a bad address is a startup error, and serves from a thread.
/// Returns the bound address, which is worth logging when the config said `:0`.
pub fn serve(metrics: Arc<Metrics>, listen: &str) -> Result<String, String> {
    let listener = TcpListener::bind(listen).map_err(|e| format!("metrics {listen}: {e}"))?;
    let bound = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| listen.to_string());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = answer(&metrics, stream);
        }
    });
    Ok(bound)
}

fn answer(metrics: &Metrics, mut stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    // One read: the request line is in the first packet of any scrape, and the
    // headers after it are of no interest. Bounded so a stuck client cannot
    // grow the buffer.
    let mut buf = [0u8; 1024];
    let n = stream.read(&mut buf)?;
    let req = String::from_utf8_lossy(&buf[..n]);
    let mut parts = req.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");
    let (status, body) = match (method, path) {
        ("GET", "/metrics") => ("200 OK", metrics.render()),
        ("GET", "/healthz") => ("200 OK", "ok\n".to_string()),
        ("GET", _) => ("404 Not Found", "try /metrics\n".to_string()),
        _ => ("405 Method Not Allowed", String::new()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/plain; version=0.0.4; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_add_and_gauges_replace() {
        let m = Metrics::new();
        m.incr("chai_messages_total", &[("outcome", "accepted")]);
        m.incr("chai_messages_total", &[("outcome", "accepted")]);
        m.incr("chai_messages_total", &[("outcome", "declined")]);
        m.set("chai_queue_waiting", &[], 3.0);
        m.set("chai_queue_waiting", &[], 1.0);

        let out = m.render();
        assert!(out.contains("chai_messages_total{outcome=\"accepted\"} 2\n"));
        assert!(out.contains("chai_messages_total{outcome=\"declined\"} 1\n"));
        assert!(out.contains("chai_queue_waiting 1\n"));
        // one header per metric, not per series
        assert_eq!(out.matches("# TYPE chai_messages_total").count(), 1);
    }

    #[test]
    fn every_series_is_described_and_typed() {
        let m = Metrics::new();
        m.incr("chai_commands_total", &[("command", "joke")]);
        let out = m.render();
        for line in out.lines().filter(|l| !l.starts_with('#')) {
            let name = line.split(['{', ' ']).next().unwrap();
            assert!(described(name), "{name} has no Desc");
        }
        // build_info carries the version, which is what a dashboard labels panels with
        assert!(out.contains(&format!(
            "chai_build_info{{version=\"{}\"}} 1\n",
            env!("CARGO_PKG_VERSION")
        )));
    }

    #[test]
    fn uptime_and_device_appear_without_being_set() {
        let out = Metrics::new().render();
        assert!(out.contains("chai_uptime_seconds "));
        // /proc exists wherever the tests run that this matters on
        assert!(out.contains("chai_load1 "));
    }

    #[test]
    fn serves_metrics_and_refuses_everything_else() {
        let m = Arc::new(Metrics::new());
        m.incr("chai_replies_total", &[("path", "chat")]);
        let addr = serve(Arc::clone(&m), "127.0.0.1:0").expect("bind");

        let fetch = |req: &str| {
            use std::io::BufRead;
            let mut s = TcpStream::connect(&addr).expect("connect");
            s.write_all(req.as_bytes()).expect("write");
            let mut body = String::new();
            let mut r = std::io::BufReader::new(s);
            r.read_to_string(&mut body).expect("read");
            let _ = r.fill_buf();
            body
        };
        assert!(fetch("GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n").contains("chai_replies_total"));
        assert!(fetch("GET /healthz HTTP/1.1\r\n\r\n").contains("200 OK"));
        assert!(fetch("GET /secrets HTTP/1.1\r\n\r\n").contains("404"));
        assert!(fetch("POST /metrics HTTP/1.1\r\n\r\n").contains("405"));
    }
}
