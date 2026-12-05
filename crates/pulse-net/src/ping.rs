//! Placeholder protocol: one `ping` → `pong` exchange per connection.
//!
//! It proves the transport and identities work end to end. Pairing (#3) will
//! add a known-devices check before any real protocol is served; until then
//! this handler accepts anyone, which is safe because it serves nothing.

use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};

use crate::{NetError, device_id_of};

const PING: &[u8] = b"ping";
const PONG: &[u8] = b"pong";
const MAX_MSG: usize = 16;

#[derive(Debug)]
pub(crate) struct PingHandler;

impl ProtocolHandler for PingHandler {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let peer = device_id_of(conn.remote_id());
        tracing::info!(%peer, "p2p connection");
        let (mut send, mut recv) = conn.accept_bi().await.map_err(AcceptError::from_err)?;
        let msg = recv
            .read_to_end(MAX_MSG)
            .await
            .map_err(AcceptError::from_err)?;
        if msg == PING {
            send.write_all(PONG).await.map_err(AcceptError::from_err)?;
            send.finish()?;
        }
        // Wait for the dialer to close, so the reply isn't cut off.
        conn.closed().await;
        Ok(())
    }
}

pub(crate) async fn ping(conn: &Connection) -> Result<(), NetError> {
    let err = |e: &dyn std::fmt::Display| NetError::Protocol(e.to_string());
    let (mut send, mut recv) = conn.open_bi().await.map_err(|e| err(&e))?;
    send.write_all(PING).await.map_err(|e| err(&e))?;
    send.finish().map_err(|e| err(&e))?;
    let reply = recv.read_to_end(MAX_MSG).await.map_err(|e| err(&e))?;
    if reply != PONG {
        return Err(NetError::Protocol("unexpected ping reply".into()));
    }
    Ok(())
}
