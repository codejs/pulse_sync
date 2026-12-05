//! Peer-to-peer transport for pulse-sync.
//!
//! Each daemon runs one iroh endpoint. Its endpoint id is the device's Ed25519
//! public key, so a [`DeviceId`] is all a peer needs to dial it.
//!
//! M2 is LAN-only: peers find each other with mDNS, and nothing is published
//! to or relayed through outside servers. iroh types stay inside this crate;
//! the rest of the daemon only sees [`DeviceId`]s and socket addresses.

mod ping;

use std::net::SocketAddr;

use iroh::endpoint::presets;
use iroh::protocol::Router;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey};
use iroh_mdns_address_lookup::MdnsAddressLookup;
use pulse_core::DeviceId;

/// ALPN for the pulse protocol. The number changes only for breaking changes;
/// finer-grained version negotiation happens in the handshake.
pub const ALPN: &[u8] = b"pulse/1";

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("invalid bind address: {0}")]
    BindAddr(String),
    #[error("cannot start mDNS discovery: {0}")]
    Mdns(String),
    #[error("cannot bind the p2p endpoint: {0}")]
    Bind(String),
    #[error("cannot connect to {device}: {reason}")]
    Connect { device: DeviceId, reason: String },
    #[error("protocol error: {0}")]
    Protocol(String),
}

/// How to start the endpoint.
#[derive(Clone)]
pub struct NetConfig {
    /// The device's Ed25519 seed (the contents of `device.key`).
    pub secret: [u8; 32],
    /// UDP port to bind on all interfaces; `0` picks a free port.
    pub bind_port: u16,
    /// Advertise and discover peers on the LAN with mDNS.
    pub mdns: bool,
}

impl std::fmt::Debug for NetConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetConfig")
            .field("secret", &"<redacted>")
            .field("bind_port", &self.bind_port)
            .field("mdns", &self.mdns)
            .finish()
    }
}

/// The running p2p endpoint. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Net {
    router: Router,
}

impl Net {
    pub async fn start(cfg: NetConfig) -> Result<Self, NetError> {
        let secret = SecretKey::from_bytes(&cfg.secret);
        let mut builder = Endpoint::builder(presets::Minimal)
            .secret_key(secret)
            .relay_mode(RelayMode::Disabled)
            .alpns(vec![ALPN.to_vec()]);
        if cfg.bind_port != 0 {
            let port = cfg.bind_port;
            builder = builder
                .clear_ip_transports()
                .bind_addr(SocketAddr::from(([0, 0, 0, 0], port)))
                .map_err(|e| NetError::BindAddr(e.to_string()))?
                .bind_addr(SocketAddr::from(([0u16; 8], port)))
                .map_err(|e| NetError::BindAddr(e.to_string()))?;
        }
        if cfg.mdns {
            builder = builder.address_lookup(MdnsAddressLookup::builder());
        }
        let endpoint = builder
            .bind()
            .await
            .map_err(|e| NetError::Bind(e.to_string()))?;
        let router = Router::builder(endpoint)
            .accept(ALPN, ping::PingHandler)
            .spawn();
        Ok(Self { router })
    }

    /// This device's id, derived from the endpoint's key.
    pub fn device_id(&self) -> DeviceId {
        device_id_of(self.router.endpoint().id())
    }

    /// Direct addresses peers on the LAN can dial.
    pub fn local_addrs(&self) -> Vec<SocketAddr> {
        let mut addrs: Vec<_> = self.router.endpoint().addr().ip_addrs().copied().collect();
        addrs.sort();
        addrs
    }

    /// Placeholder exchange until pairing and sync protocols exist: connects to
    /// `device` (at `addrs` if given, otherwise via mDNS) and checks it answers.
    /// Returns the id the remote proved it holds.
    pub async fn ping(&self, device: DeviceId, addrs: &[SocketAddr]) -> Result<DeviceId, NetError> {
        let addr = EndpointAddr::new(endpoint_id_of(device)?);
        let addr = addrs.iter().fold(addr, |a, s| a.with_ip_addr(*s));
        let conn = self
            .router
            .endpoint()
            .connect(addr, ALPN)
            .await
            .map_err(|e| NetError::Connect {
                device,
                reason: e.to_string(),
            })?;
        let remote = device_id_of(conn.remote_id());
        ping::ping(&conn).await?;
        conn.close(0u32.into(), b"done");
        Ok(remote)
    }

    /// Closes connections and stops accepting new ones.
    pub async fn shutdown(self) {
        if let Err(e) = self.router.shutdown().await {
            tracing::warn!("p2p endpoint shutdown: {e}");
        }
    }
}

/// The device id behind an iroh endpoint id (they are the same public key).
pub fn device_id_of(id: EndpointId) -> DeviceId {
    DeviceId::from_bytes(*id.as_bytes())
}

fn endpoint_id_of(device: DeviceId) -> Result<EndpointId, NetError> {
    EndpointId::from_bytes(device.as_bytes()).map_err(|e| NetError::Connect {
        device,
        reason: format!("not a valid public key: {e}"),
    })
}
