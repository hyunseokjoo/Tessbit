use super::workspace;
use std::{io::Write, net::SocketAddr};
use tessbit::Result;

pub fn gateway(address: SocketAddr, out: &mut impl Write) -> Result<()> {
    crate::gateway::run(address, workspace().ok(), out)
}
