Generated with Python's own `zlib` and `zipfile`, so the decoder in
`src/charx.rs` is checked against an independent implementation. Every byte is
fabricated: a made-up cat, random words, and a PNG signature followed by zeros.

- `stored.b64`, `fixed.b64`, `dynamic.b64`: raw deflate streams, one of each
  block type. `stored` and `fixed` inflate to `a cat with opinions`; `dynamic`
  to 6225 bytes with CRC-32 2035081196.
- `card.charx.b64`: a V3 CHARX archive with a deflated `card.json` and a stored
  `assets/icon/images/main.png`.
