//! A peer that connects and never finishes its handshake must not hold a
//! session slot for good. Time is paused, so the wait costs nothing.

#![cfg(any(feature = "tls", feature = "ws"))]

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{timeout, Instant};

/// The run functions bind by themselves, so the port has to be known first.
fn free_address() -> SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap()
}

/// Connects, sends `start`, then nothing. Returns when the server hangs up.
async fn stall(server: SocketAddr, start: &[u8]) {
    let mut stream = loop {
        match TcpStream::connect(server).await {
            Ok(stream) => break stream,
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    };
    stream.write_all(start).await.unwrap();
    let begun = Instant::now();
    let mut byte = [0];
    let end = timeout(Duration::from_secs(600), stream.read(&mut byte)).await;
    assert!(
        matches!(end, Ok(Ok(0) | Err(_))),
        "still connected after ten minutes"
    );
    assert!(
        begun.elapsed() >= Duration::from_secs(50),
        "a slow handshake has time to finish"
    );
}

#[cfg(feature = "tls")]
fn server_config() -> std::sync::Arc<tokio_rustls::rustls::ServerConfig> {
    use tokio_rustls::rustls;

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let made = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(made.key_pair.serialize_der()).unwrap();
    siphon_transport::mtls::build_rustls_server_config(vec![made.cert.der().clone()], key, None)
        .unwrap()
}

#[cfg(feature = "tls")]
#[tokio::test(start_paused = true)]
async fn a_tls_handshake_does_not_wait_forever() {
    let address = free_address();
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let bind = address.to_string();
    tokio::spawn(async move { siphon_transport::run_tls(&bind, server_config(), tx).await });
    stall(address, b"").await;
    // The start of a ClientHello.
    stall(address, &[0x16, 0x03, 0x01]).await;
}

#[cfg(feature = "ws")]
#[tokio::test(start_paused = true)]
async fn a_websocket_upgrade_does_not_wait_forever() {
    let address = free_address();
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let bind = address.to_string();
    tokio::spawn(async move { siphon_transport::run_ws(&bind, tx).await });
    stall(address, b"").await;
    stall(address, b"GET / HTTP/1.1\r\nHost: ").await;
}

#[cfg(all(feature = "ws", feature = "tls"))]
#[tokio::test(start_paused = true)]
async fn a_wss_handshake_does_not_wait_forever() {
    let address = free_address();
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let bind = address.to_string();
    tokio::spawn(async move { siphon_transport::run_wss(&bind, server_config(), tx).await });
    stall(address, b"").await;
}
