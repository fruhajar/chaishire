use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// Plain HTTP/1.1 for localhost services. No TLS on purpose: anything off-box
/// belongs behind WireGuard, not behind a bundled rustls.
pub fn post_json(url: &str, body: &str, timeout: Duration) -> Result<String, String> {
    request("POST", url, Some(body), timeout)
}

pub fn get(url: &str, timeout: Duration) -> Result<String, String> {
    request("GET", url, None, timeout)
}

fn request(
    method: &str,
    url: &str,
    body: Option<&str>,
    timeout: Duration,
) -> Result<String, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or("url must start with http:// (put TLS in the tunnel, not here)")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let addr = if authority.contains(':') {
        authority.to_string()
    } else {
        format!("{authority}:80")
    };

    let mut stream = TcpStream::connect(&addr).map_err(|e| format!("connect {addr}: {e}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;

    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nAccept: application/json\r\n\
         Connection: close\r\n"
    );
    if let Some(b) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write: {e}"))?;
    stream.flush().map_err(|e| e.to_string())?;

    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    reader.read_line(&mut status).map_err(|e| match e.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
            "read status: timed out".to_string()
        }
        _ => format!("read status: {e}"),
    })?;
    let code: u16 = status
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| format!("bad status line: {status:?}"))?;

    let mut length: Option<usize> = None;
    let mut chunked = false;
    loop {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| format!("read header: {e}"))?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().ok(),
            "transfer-encoding" if value.to_ascii_lowercase().contains("chunked") => chunked = true,
            _ => {}
        }
    }

    // GET used to read to EOF and split on the blank line, which silently left
    // chunk size lines in the body: llama.cpp never chunks, searxng does.
    let body = if chunked {
        read_chunked(&mut reader)?
    } else if let Some(n) = length {
        let mut buf = vec![0u8; n];
        reader
            .read_exact(&mut buf)
            .map_err(|e| format!("read body: {e}"))?;
        String::from_utf8_lossy(&buf).into_owned()
    } else {
        let mut buf = Vec::new();
        reader
            .read_to_end(&mut buf)
            .map_err(|e| format!("read body: {e}"))?;
        String::from_utf8_lossy(&buf).into_owned()
    };

    if !(200..300).contains(&code) {
        return Err(format!(
            "HTTP {code}: {}",
            body.chars().take(400).collect::<String>()
        ));
    }
    Ok(body)
}

fn read_chunked<R: BufRead>(reader: &mut R) -> Result<String, String> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        reader
            .read_line(&mut size_line)
            .map_err(|e| format!("read chunk size: {e}"))?;
        let size = usize::from_str_radix(size_line.trim().split(';').next().unwrap_or("0"), 16)
            .map_err(|e| format!("bad chunk size {size_line:?}: {e}"))?;
        if size == 0 {
            break;
        }
        let mut chunk = vec![0u8; size];
        reader
            .read_exact(&mut chunk)
            .map_err(|e| format!("read chunk: {e}"))?;
        out.extend_from_slice(&chunk);
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|e| format!("read chunk crlf: {e}"))?;
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::read_chunked;
    use std::io::{BufReader, Cursor};

    fn decode(raw: &[u8]) -> Result<String, String> {
        read_chunked(&mut BufReader::new(Cursor::new(raw.to_vec())))
    }

    #[test]
    fn single_and_multiple_chunks() {
        assert_eq!(decode(b"5\r\nhello\r\n0\r\n\r\n").unwrap(), "hello");
        assert_eq!(
            decode(b"5\r\nhello\r\n1\r\n \r\n5\r\nworld\r\n0\r\n\r\n").unwrap(),
            "hello world"
        );
    }

    #[test]
    fn empty_body() {
        assert_eq!(decode(b"0\r\n\r\n").unwrap(), "");
    }

    /// The reason bytes are collected before any utf8 conversion: a chunk
    /// boundary can fall inside a multi-byte character, and decoding per chunk
    /// would turn it into replacement characters.
    #[test]
    fn multibyte_split_across_a_boundary() {
        // "Příbram" cut after ř: 3 bytes then 6, so the í is whole but the
        // string is assembled from two chunks.
        let raw = b"3\r\nP\xc5\x99\r\n6\r\n\xc3\xadbram\r\n0\r\n\r\n";
        assert_eq!(decode(raw).unwrap(), "Příbram");

        let split = b"1\r\n\xc3\r\n1\r\n\xa9\r\n0\r\n\r\n";
        assert_eq!(decode(split).unwrap(), "é");
    }

    #[test]
    fn size_lines_as_servers_actually_write_them() {
        // uppercase hex, and a chunk extension after a semicolon
        assert_eq!(
            decode(b"A\r\n0123456789\r\n0\r\n\r\n").unwrap(),
            "0123456789"
        );
        assert_eq!(
            decode(b"5;name=value\r\nhello\r\n0\r\n\r\n").unwrap(),
            "hello"
        );
    }

    #[test]
    fn malformed_framing_is_an_error_not_a_panic() {
        assert!(decode(b"zz\r\nhello\r\n0\r\n\r\n").is_err(), "bad hex size");
        assert!(
            decode(b"5\r\nhi\r\n").is_err(),
            "chunk shorter than its size"
        );
        assert!(decode(b"").is_err(), "no size line at all");
    }
}
