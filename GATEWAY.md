# Gateway listener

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

Connections are closed without a protocol or upstream requests. Gateway has no
background mode or automatic startup. `filter`, `stats`, and the other commands
continue through their existing execution paths and do not start a listener.

## Regression checks

`cargo test --locked --test gateway` launches the actual CLI with temporary HOME,
configuration directories and working directories. It covers IPv4/IPv6 ephemeral
listeners, exclusive binding, pre-bind address rejection, ordinary filter and
stats behavior, and connection closure. Unix tests also cover Ctrl-C port reuse
and guaranteed child reaping when SIGINT is inherited as ignored. The signal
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
