//! `tessbit gateway`: a foreground loopback listener that forwards each
//! authenticated request to one configured model provider and records how it
//! ended. `connection` serves one client; `provider` builds the upstream
//! request; `transport` sends it; `sse` watches the reply for the first text.
use std::{
    io::Write,
    net::{SocketAddr, TcpListener},
    time::{Duration, Instant, SystemTime},
};
use tessbit::{Result, Workspace};

#[path = "gateway/connection.rs"]
mod connection;
#[path = "gateway/provider.rs"]
mod provider;
#[path = "gateway/sse.rs"]
mod sse;
#[path = "gateway/transport.rs"]
mod transport;
#[allow(unused_imports)] // Read by tests/gateway only.
pub(crate) use connection::INVALID_CHUNK;
pub(crate) use connection::{ProviderResponse, serve_connection};
pub(crate) use provider::{ModelProvider, ProviderError, ProviderRequest};
pub(crate) use transport::Transport;

const MAX_BODY: usize = 1024 * 1024;

pub fn run(address: SocketAddr, workspace: Option<Workspace>, out: &mut impl Write) -> Result<()> {
    if !address.ip().is_loopback() {
        return Err("Gateway listen address must be loopback".into());
    }
    let token = std::env::var("TESSBIT_GATEWAY_TOKEN").ok();
    let provider = ModelProvider::from_env()?;
    let transport = Transport::new()?;
    let listener = TcpListener::bind(address)?;
    writeln!(out, "Gateway listening on {}", listener.local_addr()?)?;
    out.flush()?;
    let origin = Instant::now();
    // Local request ids stay unique across Gateway restarts in one scope.
    let session = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    for (number, connection) in listener.incoming().enumerate() {
        let mut connection = connection?;
        let finished = serve_connection(
            &mut connection,
            token.as_deref(),
            &|| origin.elapsed(),
            &mut |request| {
                provider
                    .as_ref()
                    .ok_or(ProviderError::Configuration)?
                    .prepare(request)?
                    .send_once(|prepared| transport.exchange(prepared))
            },
        );
        // The response is complete before recording, so a failure here cannot
        // change it. Statistics are best effort and never stop the listener.
        drop(connection);
        if let (Some(finished), Some(workspace)) = (finished, &workspace) {
            let id = format!("{}-{session:x}-{number}", std::process::id());
            if let Err(err) = record(workspace, &id, finished) {
                eprintln!("tessbit: statistics unavailable: {err}");
            }
        }
    }
    Ok(())
}

pub(crate) fn record(workspace: &Workspace, id: &str, finished: Finished) -> Result<bool> {
    futures_executor::block_on(workspace.record_gateway_request(
        id,
        finished.relay.label(),
        finished.status,
        millis(finished.total),
        finished.first_text.map(millis),
    ))
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// How a request that reached the provider ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Relay {
    Completed,
    UpstreamFailed,
    ClientGone,
}

impl Relay {
    fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::UpstreamFailed => "upstream_failed",
            Self::ClientGone => "client_gone",
        }
    }
}

/// One provider request: how it ended, the upstream status if a response head
/// arrived, and the times from the authenticated request to the end and to the
/// first output text (None when no text arrived).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Finished {
    pub(crate) relay: Relay,
    pub(crate) status: Option<u16>,
    pub(crate) total: Duration,
    pub(crate) first_text: Option<Duration>,
}
