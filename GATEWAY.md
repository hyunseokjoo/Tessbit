# Gateway local authentication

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
The body and other headers are preserved. Authentication precedes reading the
body. The current CLI handler is a no-op and returns `204 No Content`; there is
no upstream routing, model authentication or account management in this change.

Malformed requests receive fixed `400 Bad Request` responses. Header folding,
whitespace before a header name's colon, repeated Host/Content-Length headers,
and Transfer-Encoding are rejected to avoid ambiguous parsing. A single nonempty
Host is required. Headers are limited to 16 KiB and bodies to 1 MiB, with two-second
socket read/write timeouts. Each response closes the connection; keep-alive,
chunked bodies, trailers and pipelining are unsupported.

Request failures do not print diagnostics or write statistics or database rows.
Neither fixed failure response contains configuration values, request tokens or
request bodies. Gateway still reports listener startup and ordinary bind errors.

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
and body markers. All requests are local and synthetic; none go upstream.

Implementation base for TB-60: `origin/develop` at
`62668d00e730caeee9c15b7d16bad720461ff3e8` (includes PR #89).
