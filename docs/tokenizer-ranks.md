# Regenerating `assets/o200k_base.ranks`

`assets/o200k_base.ranks` holds frozen rank-order bytes from the MIT-distributed
tiktoken-rs 0.12.1 source archive, whose package includes `assets/**/*` under
`license = "MIT"`. The full notices travel inside the asset, so they ship in the
release binary. `src/tokens/vocabulary.rs` embeds the file and defines its header
(`RANKS_HEADER`) and format.

Regenerate it offline from that pinned archive with the Python standard library only.
Cargo already keeps the source at
`~/.cargo/registry/src/*/tiktoken-rs-0.12.1/assets/o200k_base.tiktoken`.
Run from the repository root:

```sh
python3 -B - /path/to/o200k_base.tiktoken assets/o200k_base.ranks <<'PYTHON'
import base64, hashlib, pathlib, re, struct, sys
raw = pathlib.Path(sys.argv[1]).read_bytes()
assert hashlib.sha256(raw).hexdigest() == "446a9538cb6c348e3516120d7c08b09f57c36495e2acfffe59a5bf8b0cfb1a2d"
source = pathlib.Path("src/tokens/vocabulary.rs").read_text()
header = re.search(r'^const RANKS_HEADER: &str = r#"(.*?)"#;', source, re.M | re.S).group(1)
payload = bytearray()
for expected, line in enumerate(raw.splitlines()):
    token, rank = line.split()
    assert int(rank) == expected
    token = base64.b64decode(token, validate=True)
    payload += struct.pack("<H", len(token)) + token
assert expected + 1 == 199998
pathlib.Path(sys.argv[2]).write_bytes(header.encode() + b"\0" + payload)
PYTHON
```

The output is byte-identical to the committed asset (SHA-256
`554e8f659f15b145e3111fe22e6c84b5df674f0087dc7fead8be49f680501b3f`).
