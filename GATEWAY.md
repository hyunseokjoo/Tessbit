# Gateway configuration and request boundary

Run `tessbit gateway` explicitly to open a foreground TCP listener on an ephemeral
IPv4 loopback port. The command prints `Gateway listening on IP:PORT`, flushes the
line, and stays running until Ctrl-C. No workspace initialization is required.

```sh
tessbit gateway
tessbit gateway --listen 127.0.0.1:0
tessbit gateway --listen '[::1]:0'
```

Port `0` asks the operating system for a free port; a nonzero port selects a fixed
port. On normal Ctrl-C termination the operating system closes the listener, so its
port can be bound again. An occupied loopback port produces an error.

Only numeric `SocketAddr` values whose IP satisfies `is_loopback()` are accepted.
The check happens before `TcpListener::bind`. Wildcards (`0.0.0.0`, `::`), external
addresses, and IPv4-mapped IPv6 addresses are rejected with exit status 1 and no
listening announcement. Hostnames, malformed addresses and unsupported options
are usage errors (status 2). The default address is `127.0.0.1:0`.

Gateway has no background mode or automatic startup. `filter`, `stats`, and the
other commands continue through their existing execution paths and do not start
a listener.

## Local access token

Set `TESSBIT_GATEWAY_TOKEN` in the Gateway process environment before starting it.
It is read once at startup, without writing it to disk or printing it. Supply the
same value in exactly one `X-Tessbit-Token` request header. This header name is
case insensitive, and surrounding HTTP spaces/tabs are ignored. Choose a secret
token containing visible ASCII characters without spaces or commas. Missing,
empty, non-Unicode or invalid configuration denies every request; the listener
still starts so its lifecycle and port selection remain unchanged.

Gateway accepts one HTTP/1.1 request per TCP connection. Missing, empty, wrong,
repeated (including identical repeats), or comma-joined local tokens receive the
same fixed `401 Unauthorized` response. Only successfully authenticated requests
reach the handler, after the complete local authentication header is removed.
The body and other headers are preserved at this local handler boundary.
Authentication precedes reading the body. Authenticated requests reach the configured
provider only after the nonstreaming JSON check described below. Provider responses
retain their HTTP status and body bytes. A `204 No Content` response has no body
and **no Content-Length header**, as required by RFC 9110 §8.6.

Malformed requests receive fixed `400 Bad Request` responses. Header folding,
whitespace before a header name's colon, repeated Host/Content-Length headers,
and Transfer-Encoding are rejected to avoid ambiguous parsing. A single nonempty
Host is required. Headers are limited to 16 KiB and bodies to 1 MiB, with two-second
socket read/write timeouts. Each response closes the connection; keep-alive,
chunked bodies, trailers and pipelining are unsupported.

Request failures do not print diagnostics or write statistics or database rows.
Neither fixed failure response contains configuration values, request tokens or
request bodies. Gateway still reports listener startup and ordinary bind errors.

## Single provider configuration

Set both `TESSBIT_PROVIDER_ENDPOINT` and `TESSBIT_PROVIDER_TOKEN` in the Gateway
process environment. These settings are read once before the listener is bound.
They define one full endpoint and its separate Bearer credential; there is no
fallback to `TESSBIT_GATEWAY_TOKEN` or to local request credentials.

```sh
# Synthetic configuration example; no real model credentials are needed for tests.
TESSBIT_GATEWAY_TOKEN=synthetic-local-token \
TESSBIT_PROVIDER_ENDPOINT=https://models.example/v1/messages \
TESSBIT_PROVIDER_TOKEN=synthetic-upstream-token \
tessbit gateway
```

If both provider settings are absent, the loopback listener remains available;
authenticated requests receive fixed `502 Bad Gateway` responses with no provider
I/O. If either setting is present, both must be valid and nonempty. Invalid
or non-Unicode settings fail with exit status 1 before listening or any provider
I/O. The fixed diagnostic is `Invalid Gateway provider configuration`; it never
includes an endpoint, credential, local request or underlying parser error.
Configuration is never persisted. A valid provider setting does not relax local
authentication. Startup itself performs no provider I/O.

The endpoint grammar is deliberately limited:

- Lowercase `https://` with an ASCII DNS name, IPv4 address or bracketed IPv6
  address. Plain `http://` is accepted only for numeric loopback mock addresses.
- An optional decimal port from 1 to 65535; defaults are HTTPS 443 and HTTP 80.
  The path is fixed at configuration time and defaults to `/`.
- URI path characters and valid percent escapes only; no userinfo, query,
  fragment, backslash, whitespace, control characters or encoded hostname.
- DNS labels contain ASCII letters, digits and interior hyphens, with no empty
  labels or trailing dot. International names must already be ASCII encoded.

Endpoints are limited to 8192 bytes. Credentials are limited to 4096 bytes and
use RFC 6750 Bearer-token characters (letters, digits, `-._~+/` and optional
trailing `=` padding). Secrets are not trimmed. HTTPS configuration is validated
without DNS, TLS or external requests. Actual HTTPS exchanges verify the
certificate chain and hostname against the built-in public root certificates.

## Upstream construction and redirect policy

`ModelProvider::prepare` in `src/gateway/provider.rs` is called after the local
authentication gate. It constructs a fresh `POST` to the configured full path,
Host and authority, adds only the configured `Authorization: Bearer ...`, and
sets JSON Content-Type, body length and `Connection: close`. Local headers are
not copied: this removes local authentication, Authorization, Proxy-Authorization,
API-key headers, routing headers and connection-nominated headers together.
Local method, path, Host, URL headers and JSON fields cannot select a destination
or credential. The body must be one valid JSON object. Its optional top-level
`stream` field must be `false`; `true`, nonboolean values and duplicate stream
keys (including JSON-escaped keys) receive `400 Bad Request` before transport.
Nested fields do not control streaming. Other payload fields remain opaque;
URL/authentication-like fields are payload, never Gateway configuration. Valid
JSON is forwarded byte for byte without reserialization. No provider-specific
model schema is added.

`ProviderRequest::send_once` passes one prepared request to the transport in
`src/gateway/transport.rs`. It accepts only the validated provider authority,
TLS requirement, configured credential and prepared body. The blocking reqwest
client explicitly sets `redirect::Policy::none()`, `retry::never()` and
`no_proxy()`. HTTP/1 is used with connection reuse disabled. Neither proxy
environment variables nor a `Location` header can supply a second destination.
Configured paths that the HTTP URL parser would normalize (literal or encoded
dot segments) are refused before I/O, rather than silently changing the target.
Connect timeout is five seconds; the whole upstream exchange has a 600-second
timeout, because non-streaming model calls can run for minutes and a premature
502 would make client SDKs retry an already billed request. Certificate-chain and hostname verification remain enabled.

Gateway refuses every 300–399 response and returns a fixed `502 Bad Gateway`.
Transport failures and an absent provider also return that fixed response.
Other final statuses, including 429 and 5xx, retain their status and complete
body bytes. The response body is buffered, never parsed as JSON or converted
to text; automatic gzip/brotli/deflate/zstd decompression is disabled. HTTP
chunk framing is decoded into entity bytes. Gateway writes its own response
framing and closes the local connection; upstream headers, cookies and reason
phrases are not relayed. No request or response body, key, authorization header
or underlying transport error is logged or persisted. Response Debug output
contains only status and body length.

Multi-provider selection, automatic routing, SSE (#28), real model calls,
account credentials and user subscription reuse are outside this change.

## Regression checks

`cargo test --locked --test gateway` launches the actual CLI with temporary HOME,
configuration directories and working directories. It covers IPv4/IPv6 ephemeral
listeners, exclusive binding, pre-bind address rejection, ordinary filter and
stats behavior, and authentication refusal without configuration. Unix tests also
cover Ctrl-C port reuse and guaranteed child reaping when SIGINT is inherited as
ignored. The signal
helper changes dispositions only in forked children before exec; the test runner
keeps its own signal state. Tests always kill and wait for children during cleanup.

On macOS the suite inspects the streaming filter with `lsof` and runs filter and
stats with `sandbox-exec` denying network binds, with Gateway as a positive
control. Linux checks streaming-filter socket ownership through `/proc`. IPv6
loopback must be available; the IPv6 tests do not silently skip unsupported hosts.

Run the suite with SIGINT ignored by the parent as well:

```sh
python3 -c 'import os, signal; signal.signal(signal.SIGINT, signal.SIG_IGN); os.execvp("cargo", ["cargo", "test", "--locked", "--test", "gateway"])'
```

The Ctrl-C regression resets SIGINT to its default disposition only in its own
Gateway child. Cleanup separately verifies forced termination and reaping of
children that keep the ignored disposition. No real account or deployment is used.

The same suite runs a temporary loopback mock server through Gateway's actual
connection entry point. It counts handler calls for missing/wrong/valid tokens,
absent/empty/invalid configuration, duplicate/mixed-case/comma-joined headers and
malformed/incomplete requests. It compares authenticated handler input byte for
byte to the expected request without the local header. CLI tests additionally
initialize a temporary database, verify its bytes stay unchanged and scan every
temporary artifact (including DB sidecars and stdout/stderr) for synthetic token
and body markers. All requests are local and synthetic; no external model is used.

Provider regressions use two ephemeral loopback mock destinations and the real
Gateway authentication, construction and status-policy code. A raw test adapter
connects to the authority and writes the bytes selected by Gateway; it returns
the actual mock HTTP status without implementing routing or redirect policy.
Header, Host, path and body destination/authentication attacks reach only the
configured server, with exactly the configured upstream credential and no local
or injected header credentials. Actual 3xx responses with a Location pointing to
the second mock are refused by Gateway, and the second server receives no
connection. Invalid settings invoke the exchange zero times. HTTPS/default-port
and IPv6 construction tests do not open sockets. Temporary CLI environments cover
partial/invalid/non-Unicode configuration, secret-free stdout/stderr and artifacts,
unchanged DB bytes, continued local authentication and the 204 framing regression
through an actual provider exchange.

Implementation base for TB-61: `origin/develop` at
`8b220cedb30248dc785d5e3b503d1a3f8c80e718` (includes PR #92 / TB-60 and #88).

### TB-27 forwarding regression coverage

`tests/gateway/forwarding.rs` uses the actual Rust transport and CLI with temporary
HOME/configuration directories, an initialized temporary SQLite database,
loopback listeners on port 0, synthetic model data and synthetic credentials.
It proves that 200 and 429 each produce exactly one upstream request and preserve
status and binary response bytes; streaming and authentication failures produce
zero upstream requests. It checks routing/header injection, all proxy environment
variables, every supported redirect class, retryable HTTP errors, a dropped
connection, chunked/gzip entity-byte preservation, unchanged database bytes and
all temporary artifacts for leaked bodies, keys or authorization headers.

`src/gateway/tls_tests.rs` uses Python 3's standard-library TLS server on an
ephemeral loopback port. The committed fixture CA, certificate and private key in
`tests/gateway/fixtures/` are public synthetic test material, valid 2020–2120.
The certificate covers only DNS `localhost`. Tests reject an untrusted chain,
accept it when that fixture CA is added only to the test client, and reject an IP
hostname mismatch even with the trusted CA. The mock also rejects extra
connections. Python 3 at `/usr/bin/python3` is required for this test; no external
model, real account or actual conversation history is used.

Run the repository CI checks with build and test concurrency limited locally:

```sh
CARGO_BUILD_JOBS=1 cargo fmt --all -- --check
CARGO_BUILD_JOBS=1 cargo check --locked --all-targets --all-features
CARGO_BUILD_JOBS=1 cargo clippy --locked --all-targets --all-features -- -D warnings
CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1 cargo test --locked --all-features
CARGO_BUILD_JOBS=1 cargo test --locked --bench filters
cargo audit --file Cargo.lock
```

Implementation base for TB-27: `origin/develop` at
`22b124e399d81153a98582f471fb33b2d6af98ee` (includes PR #104 / TB-61).
