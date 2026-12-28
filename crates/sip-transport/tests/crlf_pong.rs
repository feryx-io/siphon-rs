// siphon-rs - The Siphon SIP Stack
// Copyright (C) 2026 siphon-rs contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT
//
//! RFC 5626 §4.4.1: a server that receives a double-CRLF ping on a stream
//! answers it at once with a single-CRLF pong on the same connection. A
//! client using outbound keepalives takes a missing pong as a dead flow.
//! Proved over TCP and TLS, for a whole ping, one split across writes,
//! and a single CRLF (a pong or stray line break), which gets no answer.

use std::net::SocketAddr;
use std::time::Duration;

use siphon_transport::{run_tcp, InboundPacket};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;

const OPTIONS: &[u8] = b"OPTIONS sip:probe SIP/2.0\r\n\
Via: SIP/2.0/TCP 127.0.0.1;branch=z9hG4bK-pong\r\n\
From: <sip:phone@127.0.0.1>;tag=1\r\n\
To: <sip:probe@127.0.0.1>\r\n\
Call-ID: pong-call-1@host\r\n\
CSeq: 1 OPTIONS\r\n\
Content-Length: 0\r\n\r\n";

async fn free_addr() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    addr
}

/// What arrives within `wait`, or nothing.
async fn read_within<S: AsyncRead + Unpin>(conn: &mut S, wait: Duration) -> Vec<u8> {
    let mut buf = vec![0u8; 64];
    match timeout(wait, conn.read(&mut buf)).await {
        Ok(Ok(n)) => buf[..n].to_vec(),
        Ok(Err(e)) => panic!("read failed: {e}"),
        Err(_) => Vec::new(),
    }
}

/// A registered phone's connection: one message, then pings.
async fn pings_are_answered<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut S,
    rx: &mut mpsc::Receiver<InboundPacket>,
) {
    conn.write_all(OPTIONS).await.unwrap();
    timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("the message within 2 s")
        .expect("a packet");

    // A whole ping.
    conn.write_all(b"\r\n\r\n").await.unwrap();
    conn.flush().await.unwrap();
    assert_eq!(
        read_within(conn, Duration::from_secs(2)).await,
        b"\r\n",
        "a ping is answered with one CRLF"
    );

    // A ping split across two writes.
    conn.write_all(b"\r\n").await.unwrap();
    conn.flush().await.unwrap();
    assert!(
        read_within(conn, Duration::from_millis(300))
            .await
            .is_empty(),
        "half a ping is not answered"
    );
    conn.write_all(b"\r\n").await.unwrap();
    conn.flush().await.unwrap();
    assert_eq!(
        read_within(conn, Duration::from_secs(2)).await,
        b"\r\n",
        "the split ping is answered once whole"
    );

    // A single CRLF before a message (a pong to the server's own ping)
    // gets no answer, and the message still arrives.
    conn.write_all(b"\r\n").await.unwrap();
    conn.write_all(OPTIONS).await.unwrap();
    conn.flush().await.unwrap();
    timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("the message after a pong within 2 s")
        .expect("a packet");
    assert!(
        read_within(conn, Duration::from_millis(300))
            .await
            .is_empty(),
        "a pong is not answered"
    );
}

#[tokio::test]
async fn a_ping_over_tcp_is_answered_with_a_pong() {
    let addr = free_addr().await;
    let (tx, mut rx) = mpsc::channel::<InboundPacket>(8);
    tokio::spawn(async move {
        let _ = run_tcp(&addr.to_string(), tx).await;
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    let mut conn = TcpStream::connect(addr).await.expect("connect");
    pings_are_answered(&mut conn, &mut rx).await;
}

#[cfg(feature = "tls")]
// rustls' `builder()` is deprecated in favour of naming a provider, as in
// tls_swap.rs; the process-wide default is installed first.
#[allow(deprecated)]
mod tls {
    use super::*;
    use rcgen::{CertificateParams, KeyPair};
    use siphon_transport::run_tls;
    use std::sync::Arc;
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
    use tokio_rustls::rustls::{ClientConfig, ServerConfig};
    use tokio_rustls::TlsConnector;

    #[tokio::test]
    async fn a_ping_over_tls_is_answered_with_a_pong() {
        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        let key_pair = KeyPair::generate().expect("keypair");
        let cert = CertificateParams::new(vec!["localhost".to_string()])
            .expect("params")
            .self_signed(&key_pair)
            .expect("self-sign");
        let cert_der = CertificateDer::from(cert.der().to_vec());
        let key_der = PrivateKeyDer::try_from(key_pair.serialize_der()).expect("key der");
        let server = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der.clone()], key_der)
            .expect("server config");
        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        roots.add(cert_der).expect("add root");
        let client = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();

        let addr = free_addr().await;
        let (tx, mut rx) = mpsc::channel::<InboundPacket>(8);
        let server = Arc::new(server);
        tokio::spawn(async move {
            let _ = run_tls(&addr.to_string(), server, tx).await;
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        let tcp = TcpStream::connect(addr).await.expect("connect");
        let mut conn = TlsConnector::from(Arc::new(client))
            .connect(ServerName::try_from("localhost").unwrap(), tcp)
            .await
            .expect("tls handshake");
        pings_are_answered(&mut conn, &mut rx).await;
    }
}
