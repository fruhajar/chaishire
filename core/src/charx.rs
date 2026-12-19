//! CHARX, the V3 card archive: a zip with `card.json` at the root and the art
//! under `assets/`. Read here with a small zip reader and a deflate decoder of
//! our own rather than a crate, on the same argument as everything else in this
//! repository; the decoder follows the structure of zlib's reference `puff.c`.
//!
//! Everything is bounds-checked, and nothing inflates past `card::MAX_BYTES`,
//! because a card is a file somebody sent and a zip bomb is the obvious attack.

use serde_json::Value;

const LBASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEXT: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DBASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DEXT: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
/// The order code-length code lengths arrive in, from RFC 1951 3.2.7.
const ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    count: u32,
}

impl Bits<'_> {
    fn take(&mut self, need: u32) -> Result<u32, String> {
        while self.count < need {
            let byte = *self
                .data
                .get(self.pos)
                .ok_or("deflate: the data ends early")?;
            self.pos += 1;
            self.buf |= u64::from(byte) << self.count;
            self.count += 8;
        }
        let value = (self.buf & ((1u64 << need) - 1)) as u32;
        self.buf >>= need;
        self.count -= need;
        Ok(value)
    }
}

/// A canonical Huffman code as counts per length and symbols in code order.
struct Huffman {
    count: [u16; 16],
    symbol: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self, String> {
        let mut count = [0u16; 16];
        for &l in lengths {
            count[usize::from(l)] += 1;
        }
        // Over-subscribed lengths describe no code at all. Incomplete ones are
        // legal (a single distance code is the usual case) and only fail if a
        // missing code is actually read.
        let mut left: i32 = 1;
        for &c in &count[1..] {
            left = (left << 1) - i32::from(c);
            if left < 0 {
                return Err("deflate: an over-subscribed Huffman code".into());
            }
        }
        let mut offs = [0u16; 16];
        for len in 1..15 {
            offs[len + 1] = offs[len] + count[len];
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbol[usize::from(offs[usize::from(l)])] = sym as u16;
                offs[usize::from(l)] += 1;
            }
        }
        Ok(Self { count, symbol })
    }

    fn decode(&self, bits: &mut Bits) -> Result<u16, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= bits.take(1)? as i32;
            let count = i32::from(self.count[len]);
            if code - count < first {
                return self
                    .symbol
                    .get((index + code - first) as usize)
                    .copied()
                    .ok_or_else(|| "deflate: a code with no symbol".to_string());
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("deflate: a code that is not in the table".into())
    }
}

fn codes(
    bits: &mut Bits,
    out: &mut Vec<u8>,
    lit: &Huffman,
    dist: &Huffman,
    limit: usize,
) -> Result<(), String> {
    loop {
        let sym = lit.decode(bits)?;
        match sym {
            0..=255 => out.push(sym as u8),
            256 => return Ok(()),
            _ => {
                let s = usize::from(sym - 257);
                let base = *LBASE.get(s).ok_or("deflate: a bad length code")?;
                let len = usize::from(base) + bits.take(u32::from(LEXT[s]))? as usize;
                let d = usize::from(dist.decode(bits)?);
                let base = *DBASE.get(d).ok_or("deflate: a bad distance code")?;
                let back = usize::from(base) + bits.take(u32::from(DEXT[d]))? as usize;
                if back > out.len() {
                    return Err("deflate: a distance before the start of the data".into());
                }
                for _ in 0..len {
                    let b = out[out.len() - back];
                    out.push(b);
                }
            }
        }
        if out.len() > limit {
            return Err(format!("deflate: inflates past {limit} bytes"));
        }
    }
}

/// Raw deflate, as zip stores it: no zlib header, no checksum.
pub fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let mut bits = Bits {
        data,
        pos: 0,
        buf: 0,
        count: 0,
    };
    let mut out = Vec::new();
    loop {
        let last = bits.take(1)?;
        match bits.take(2)? {
            0 => {
                // Stored: realign to a byte, then LEN and its complement.
                bits.buf = 0;
                bits.count = 0;
                let p = bits.pos;
                let head = data
                    .get(p..p + 4)
                    .ok_or("deflate: a stored block ends early")?;
                let len = usize::from(u16::from_le_bytes([head[0], head[1]]));
                let nlen = u16::from_le_bytes([head[2], head[3]]);
                if nlen != !(len as u16) {
                    return Err("deflate: a stored block length that does not check".into());
                }
                let body = data
                    .get(p + 4..p + 4 + len)
                    .ok_or("deflate: a stored block ends early")?;
                out.extend_from_slice(body);
                bits.pos = p + 4 + len;
                if out.len() > limit {
                    return Err(format!("deflate: inflates past {limit} bytes"));
                }
            }
            1 => {
                let mut lengths = [0u8; 288];
                lengths[..144].fill(8);
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                lengths[280..].fill(8);
                let lit = Huffman::new(&lengths)?;
                let dist = Huffman::new(&[5u8; 30])?;
                codes(&mut bits, &mut out, &lit, &dist, limit)?;
            }
            2 => {
                let nlen = bits.take(5)? as usize + 257;
                let ndist = bits.take(5)? as usize + 1;
                let ncode = bits.take(4)? as usize + 4;
                if nlen > 286 || ndist > 30 {
                    return Err("deflate: too many codes in a dynamic block".into());
                }
                let mut lengths = [0u8; 320];
                for &i in ORDER.iter().take(ncode) {
                    lengths[i] = bits.take(3)? as u8;
                }
                let lencode = Huffman::new(&lengths[..19])?;
                let mut i = 0;
                while i < nlen + ndist {
                    let sym = lencode.decode(&mut bits)?;
                    if sym < 16 {
                        lengths[i] = sym as u8;
                        i += 1;
                        continue;
                    }
                    let (value, repeat) = match sym {
                        16 => {
                            let prev = *lengths
                                .get(i.wrapping_sub(1))
                                .filter(|_| i > 0)
                                .ok_or("deflate: a repeat with nothing before it")?;
                            (prev, 3 + bits.take(2)? as usize)
                        }
                        17 => (0, 3 + bits.take(3)? as usize),
                        _ => (0, 11 + bits.take(7)? as usize),
                    };
                    if i + repeat > nlen + ndist {
                        return Err("deflate: code lengths run past the end".into());
                    }
                    lengths[i..i + repeat].fill(value);
                    i += repeat;
                }
                if lengths[256] == 0 {
                    return Err("deflate: a block with no end code".into());
                }
                let lit = Huffman::new(&lengths[..nlen])?;
                let dist = Huffman::new(&lengths[nlen..nlen + ndist])?;
                codes(&mut bits, &mut out, &lit, &dist, limit)?;
            }
            _ => return Err("deflate: block type 3 does not exist".into()),
        }
        if last == 1 {
            return Ok(out);
        }
    }
}

/// CRC-32 as zip uses it. Bitwise rather than table-driven: cards are small.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn u16_at(b: &[u8], at: usize) -> Result<usize, String> {
    b.get(at..at + 2)
        .map(|s| usize::from(u16::from_le_bytes([s[0], s[1]])))
        .ok_or_else(|| "zip: a header runs past the end".to_string())
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| "zip: a header runs past the end".to_string())
}

/// One file in the archive, as its central directory describes it.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    method: usize,
    crc: u32,
    packed: usize,
    size: usize,
    local: usize,
}

pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

pub fn entries(zip: &[u8]) -> Result<Vec<Entry>, String> {
    // The end-of-central-directory record is the last 22 bytes plus a comment
    // of at most 64 KiB, so it is searched for backwards from the end.
    let floor = zip.len().saturating_sub(22 + 65_535);
    let eocd = (floor..zip.len().saturating_sub(21))
        .rev()
        .find(|&i| zip[i..].starts_with(b"PK\x05\x06"))
        .ok_or("zip: no end of central directory; not a zip, or truncated")?;
    let total = u16_at(zip, eocd + 10)?;
    let mut at = u32_at(zip, eocd + 16)? as usize;
    let mut out = Vec::with_capacity(total.min(256));
    for _ in 0..total {
        if !zip.get(at..).is_some_and(|s| s.starts_with(b"PK\x01\x02")) {
            return Err("zip: a broken central directory".into());
        }
        let flags = u16_at(zip, at + 8)?;
        let (packed, size) = (u32_at(zip, at + 20)?, u32_at(zip, at + 24)?);
        if packed == u32::MAX || size == u32::MAX {
            return Err("zip: zip64 archives are not supported".into());
        }
        let name_len = u16_at(zip, at + 28)?;
        let skip = name_len + u16_at(zip, at + 30)? + u16_at(zip, at + 32)?;
        let name = zip
            .get(at + 46..at + 46 + name_len)
            .ok_or("zip: a file name runs past the end")?;
        if flags & 1 == 1 {
            return Err("zip: encrypted archives are not supported".into());
        }
        out.push(Entry {
            name: String::from_utf8_lossy(name).into_owned(),
            method: u16_at(zip, at + 10)?,
            crc: u32_at(zip, at + 16)?,
            packed: packed as usize,
            size: size as usize,
            local: u32_at(zip, at + 42)? as usize,
        });
        at += 46 + skip;
    }
    Ok(out)
}

/// One file's contents, checked against its CRC.
pub fn extract(zip: &[u8], entry: &Entry, limit: usize) -> Result<Vec<u8>, String> {
    if entry.size > limit {
        return Err(format!("zip: {} is larger than {limit} bytes", entry.name));
    }
    let at = entry.local;
    if !zip.get(at..).is_some_and(|s| s.starts_with(b"PK\x03\x04")) {
        return Err(format!("zip: no local header for {}", entry.name));
    }
    let start = at + 30 + u16_at(zip, at + 26)? + u16_at(zip, at + 28)?;
    let packed = zip
        .get(start..start + entry.packed)
        .ok_or_else(|| format!("zip: {} runs past the end", entry.name))?;
    let data = match entry.method {
        0 => packed.to_vec(),
        8 => inflate(packed, limit)?,
        m => return Err(format!("zip: {} uses compression method {m}", entry.name)),
    };
    if data.len() != entry.size || crc32(&data) != entry.crc {
        return Err(format!("zip: {} does not match its checksum", entry.name));
    }
    Ok(data)
}

fn find<'a>(all: &'a [Entry], name: &str) -> Option<&'a Entry> {
    all.iter().find(|e| e.name == name)
}

/// The card inside a CHARX: `card.json` at the root, as the V3 spec says.
pub fn card_json(zip: &[u8]) -> Result<String, String> {
    let all = entries(zip)?;
    let entry = find(&all, "card.json").ok_or("this CHARX has no card.json at its root")?;
    let bytes = extract(zip, entry, crate::card::MAX_BYTES as usize)?;
    String::from_utf8(bytes).map_err(|_| "card.json is not UTF-8".to_string())
}

/// The character's own picture, for the Signal profile: the asset the card
/// names as its main icon, else the first image under `assets/icon/`.
pub fn icon(zip: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let all = entries(zip)?;
    let card: Value =
        serde_json::from_str(&card_json(zip)?).map_err(|e| format!("card.json: {e}"))?;
    let assets = card["data"]["assets"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let named = assets
        .iter()
        .filter(|a| a["type"] == "icon")
        .min_by_key(|a| a["name"] != "main")
        .and_then(|a| a["uri"].as_str())
        .and_then(|uri| {
            // The spec spells it "embeded"; accept the dictionary spelling too.
            uri.strip_prefix("embeded://")
                .or_else(|| uri.strip_prefix("embedded://"))
        });
    let image = |n: &str| {
        let n = n.to_lowercase();
        [".png", ".jpg", ".jpeg", ".webp"]
            .iter()
            .any(|x| n.ends_with(x))
    };
    let chosen = named.and_then(|path| find(&all, path)).or_else(|| {
        all.iter()
            .find(|e| e.name.starts_with("assets/icon/") && image(&e.name))
    });
    chosen
        .map(|e| extract(zip, e, crate::card::MAX_BYTES as usize))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(text: &str) -> Vec<u8> {
        crate::base64::decode(text.trim()).unwrap()
    }

    #[test]
    fn all_three_block_types_inflate() {
        let stored = fixture(include_str!("../fixtures/charx/stored.b64"));
        let fixed = fixture(include_str!("../fixtures/charx/fixed.b64"));
        assert_eq!(inflate(&stored, 1000).unwrap(), b"a cat with opinions");
        assert_eq!(inflate(&fixed, 1000).unwrap(), b"a cat with opinions");
        let dynamic = fixture(include_str!("../fixtures/charx/dynamic.b64"));
        let out = inflate(&dynamic, 100_000).unwrap();
        assert_eq!(out.len(), 6225);
        assert_eq!(crc32(&out), 2_035_081_196);
    }

    #[test]
    fn inflating_stops_at_the_limit_and_on_garbage() {
        let dynamic = fixture(include_str!("../fixtures/charx/dynamic.b64"));
        assert!(inflate(&dynamic, 1000).unwrap_err().contains("past 1000"));
        assert!(inflate(&dynamic[..40], 100_000).is_err(), "truncated");
        assert!(inflate(&[0xff, 0xff, 0xff], 100).is_err(), "block type 3");
    }

    #[test]
    fn a_charx_yields_its_card_and_its_icon() {
        let zip = fixture(include_str!("../fixtures/charx/card.charx.b64"));
        assert!(is_zip(&zip));
        let json = card_json(&zip).unwrap();
        assert!(json.contains("Testcat"));
        let icon = icon(&zip).unwrap().unwrap();
        assert!(icon.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn a_damaged_archive_is_refused_not_misread() {
        let mut zip = fixture(include_str!("../fixtures/charx/card.charx.b64"));
        // Flip a byte inside the deflated card.json: the CRC must catch it if
        // the decoder does not.
        zip[60] ^= 0x55;
        assert!(card_json(&zip).is_err());
        assert!(entries(b"PK\x03\x04 not really").is_err());
    }
}
