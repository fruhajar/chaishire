//! Standard base64, which is all that is needed to put an image in a data URL
//! and to read the JSON out of a character card. No crate for forty lines, and
//! the RFC 4648 vectors pin it down.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        let idx = [n >> 18 & 63, n >> 12 & 63, n >> 6 & 63, n & 63];
        out.push(ALPHABET[idx[0] as usize] as char);
        out.push(ALPHABET[idx[1] as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[idx[2] as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[idx[3] as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Whitespace is skipped, because a PNG text chunk written by one tool and read
/// by another has line breaks in it as often as not. Anything else outside the
/// alphabet is an error rather than a silently shorter answer.
pub fn decode(text: &str) -> Result<Vec<u8>, String> {
    let mut acc: u32 = 0;
    let mut bits = 0;
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    for c in text.bytes() {
        if c.is_ascii_whitespace() || c == b'=' {
            continue;
        }
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            // URL-safe input turns up in the wild, and accepting it costs two arms.
            b'-' => 62,
            b'_' => 63,
            other => return Err(format!("not base64: byte {other:#04x}")),
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits & 0xFF) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};

    #[test]
    fn rfc4648_vectors() {
        assert_eq!(encode(b""), "");
        assert_eq!(encode(b"f"), "Zg==");
        assert_eq!(encode(b"fo"), "Zm8=");
        assert_eq!(encode(b"foo"), "Zm9v");
        assert_eq!(encode(b"foob"), "Zm9vYg==");
        assert_eq!(encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn decoding_round_trips_and_refuses_rubbish() {
        for case in ["", "f", "fo", "foo", "foob", "fooba", "foobar"] {
            assert_eq!(decode(&encode(case.as_bytes())).unwrap(), case.as_bytes());
        }
        let big: Vec<u8> = (0..=255u8).collect();
        assert_eq!(decode(&encode(&big)).unwrap(), big);
        // line breaks inside a PNG text chunk are normal
        assert_eq!(decode("Zm9v\nYmFy").unwrap(), b"foobar");
        assert_eq!(decode("Zm9vYmFy").unwrap(), b"foobar");
        // url-safe alphabet, same bytes
        assert_eq!(decode("/9j/4A==").unwrap(), decode("_9j_4A").unwrap());
        assert!(decode("Zm9v!").is_err());
        // a truncated group yields the bytes it completed, not an error: a torn
        // chunk should still parse as far as it goes
        assert_eq!(decode("Zm9vY").unwrap(), b"foo");
    }

    #[test]
    fn high_bytes_and_length() {
        // a JPEG's first bytes, which exercise the top bits of the alphabet
        assert_eq!(encode(&[0xFF, 0xD8, 0xFF, 0xE0]), "/9j/4A==");
        let big: Vec<u8> = (0..=255u8).collect();
        assert_eq!(encode(&big).len(), 256_usize.div_ceil(3) * 4);
        assert!(
            encode(&big)
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
        );
    }
}
