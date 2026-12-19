//! The embedded `o200k_base` rank table (`assets/o200k_base.ranks`): its
//! format, license header, and the loader that validates it.
use super::Unmeasured;
use rustc_hash::FxHashMap;
use std::sync::OnceLock;

// Frozen rank-order bytes from the MIT-distributed tiktoken-rs 0.12.1 source
// archive, whose package includes assets/**/* under license = "MIT".
// The complete notices travel inside the asset and hence the release binary.
// Regenerate offline from that pinned archive (Python standard library only):
//
// python3 -B - /path/to/o200k_base.tiktoken assets/o200k_base.ranks <<'PYTHON'
// import base64, hashlib, pathlib, re, struct, sys
// raw = pathlib.Path(sys.argv[1]).read_bytes()
// assert hashlib.sha256(raw).hexdigest() == "446a9538cb6c348e3516120d7c08b09f57c36495e2acfffe59a5bf8b0cfb1a2d"
// source = pathlib.Path("src/tokens/vocabulary.rs").read_text()
// header = re.search(r'^const RANKS_HEADER: &str = r#"(.*?)"#;', source, re.M | re.S).group(1)
// payload = bytearray()
// for expected, line in enumerate(raw.splitlines()):
//     token, rank = line.split()
//     assert int(rank) == expected
//     token = base64.b64decode(token, validate=True)
//     payload += struct.pack("<H", len(token)) + token
// assert expected + 1 == 199998
// pathlib.Path(sys.argv[2]).write_bytes(header.encode() + b"\0" + payload)
// PYTHON
const RANKS_HEADER: &str = r#"Tessbit o200k_base rank-order encoding, version 1
Source: tiktoken-rs 0.12.1 assets/o200k_base.tiktoken
Upstream commit: 72a5a800651a1cea1ad609292446ba02c80e3bcd
Source SHA256: 446a9538cb6c348e3516120d7c08b09f57c36495e2acfffe59a5bf8b0cfb1a2d
Public source: https://openaipublic.blob.core.windows.net/encodings/o200k_base.tiktoken
Format: this header, NUL, 199998 entries of u16 LE length then token bytes; rank is entry index.

MIT License

Copyright (c) 2023 Roger Zurawicki
Copyright (c) 2022 OpenAI, Shantanu Jain

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
"#;
const RANK_COUNT: usize = 199_998;
static RANKS_BYTES: &[u8] = include_bytes!("../../assets/o200k_base.ranks");

fn load_ranks(data: &[u8]) -> Result<FxHashMap<Vec<u8>, tiktoken_rs::Rank>, String> {
    let mut rest = data
        .strip_prefix(RANKS_HEADER.as_bytes())
        .and_then(|r| r.strip_prefix(&[0]))
        .ok_or("invalid embedded o200k_base header")?;
    let mut ranks = FxHashMap::with_capacity_and_hasher(RANK_COUNT, Default::default());
    for rank in 0..RANK_COUNT {
        let (length, tail) = rest
            .split_at_checked(2)
            .ok_or("truncated o200k_base length")?;
        let length = usize::from(u16::from_le_bytes([length[0], length[1]]));
        if !(1..=128).contains(&length) {
            return Err("invalid o200k_base token length".into());
        }
        let (token, tail) = tail
            .split_at_checked(length)
            .ok_or("truncated o200k_base token")?;
        if ranks
            .insert(token.to_vec(), rank as tiktoken_rs::Rank)
            .is_some()
        {
            return Err("duplicate o200k_base token".into());
        }
        rest = tail;
    }
    if !rest.is_empty() || (0..=255).any(|b| !ranks.contains_key(&[b][..])) {
        return Err("invalid o200k_base vocabulary".into());
    }
    Ok(ranks)
}

pub(super) fn short_ranks() -> Result<&'static FxHashMap<Vec<u8>, tiktoken_rs::Rank>, Unmeasured> {
    static RANKS: OnceLock<Result<FxHashMap<Vec<u8>, tiktoken_rs::Rank>, String>> = OnceLock::new();
    RANKS
        // Keep the complete embedded notices, even under release optimization.
        .get_or_init(|| load_ranks(std::hint::black_box(RANKS_BYTES)))
        .as_ref()
        .map_err(|why| Unmeasured::TokenizerUnavailable(why.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_vocabulary_matches_every_original_rank_and_byte() {
        use sha2::{Digest, Sha256};
        let ranks = load_ranks(RANKS_BYTES).unwrap();
        let original = tiktoken_rs::o200k_base().unwrap();
        assert_eq!(ranks.len(), RANK_COUNT);
        for (token, &rank) in &ranks {
            assert_eq!(
                *token,
                original.decode_bytes(&[rank]).unwrap(),
                "rank {rank}"
            );
        }
        assert_eq!(
            format!("{:x}", Sha256::digest(RANKS_BYTES)),
            "554e8f659f15b145e3111fe22e6c84b5df674f0087dc7fead8be49f680501b3f"
        );
    }

    #[test]
    fn malformed_vocabulary_is_an_error_never_a_count() {
        assert!(load_ranks(b"").is_err());
        assert!(load_ranks(&RANKS_BYTES[..RANKS_BYTES.len() - 1]).is_err());
        let mut trailing = RANKS_BYTES.to_vec();
        trailing.push(0);
        assert!(load_ranks(&trailing).is_err());
        let mut duplicate = RANKS_BYTES.to_vec();
        let start = RANKS_HEADER.len() + 1;
        duplicate[start + 5] = duplicate[start + 2];
        assert_eq!(
            load_ranks(&duplicate).unwrap_err(),
            "duplicate o200k_base token"
        );
    }
}
