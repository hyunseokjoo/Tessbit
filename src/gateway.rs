use std::{
    io::Write,
    net::{SocketAddr, TcpListener},
};
use tessbit::Result;

pub fn run(address: SocketAddr, out: &mut impl Write) -> Result<()> {
    if !address.ip().is_loopback() {
        return Err("Gateway listen address must be loopback".into());
    }
    let listener = TcpListener::bind(address)?;
    writeln!(out, "Gateway listening on {}", listener.local_addr()?)?;
    out.flush()?;
    // TB-59 only owns the listener lifecycle. Connections carry no protocol yet.
    for connection in listener.incoming() {
        drop(connection?);
    }
    Ok(())
}
