use std::time::Duration;

use ed25519_dalek::SigningKey;
use pulse_core::DeviceId;
use pulse_net::{Net, NetConfig};

fn config(seed: u8, mdns: bool) -> NetConfig {
    NetConfig {
        secret: [seed; 32],
        bind_port: 0,
        mdns,
    }
}

#[tokio::test]
async fn device_id_matches_ed25519_public_key() {
    let net = Net::start(config(7, false)).await.unwrap();
    let expected =
        DeviceId::from_bytes(SigningKey::from_bytes(&[7; 32]).verifying_key().to_bytes());
    assert_eq!(net.device_id(), expected);
    net.shutdown().await;
}

#[tokio::test]
async fn two_endpoints_ping_over_direct_addresses() {
    let a = Net::start(config(1, false)).await.unwrap();
    let b = Net::start(config(2, false)).await.unwrap();
    assert!(
        !b.local_addrs().is_empty(),
        "endpoint has no direct addresses"
    );

    let remote = tokio::time::timeout(
        Duration::from_secs(10),
        a.ping(b.device_id(), &b.local_addrs()),
    )
    .await
    .expect("ping timed out")
    .unwrap();
    assert_eq!(remote, b.device_id());

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn ping_to_unknown_device_fails() {
    let a = Net::start(config(3, false)).await.unwrap();
    let b = Net::start(config(4, false)).await.unwrap();
    // Right address, wrong identity: the TLS handshake must reject it.
    let impostor =
        DeviceId::from_bytes(SigningKey::from_bytes(&[5; 32]).verifying_key().to_bytes());
    let res =
        tokio::time::timeout(Duration::from_secs(10), a.ping(impostor, &b.local_addrs())).await;
    let res = res.expect("expected a rejection, not a timeout");
    assert!(res.is_err(), "connected to the wrong device");
    a.shutdown().await;
    b.shutdown().await;
}

/// Multicast is often blocked on CI runners; run with `--ignored` locally.
#[tokio::test]
#[ignore]
async fn two_endpoints_find_each_other_with_mdns() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
    let a = Net::start(config(8, true)).await.unwrap();
    let b = Net::start(config(9, true)).await.unwrap();
    let remote = tokio::time::timeout(Duration::from_secs(20), a.ping(b.device_id(), &[]))
        .await
        .expect("mDNS discovery timed out")
        .unwrap();
    assert_eq!(remote, b.device_id());
    a.shutdown().await;
    b.shutdown().await;
}
