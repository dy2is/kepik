//! One bounded HTTP exchange shared by the Windows sandbox and daemon tests.
//! No external service or account is involved.

use std::{net::TcpListener, time::Duration};

pub struct Probe {
    port: u16,
    server: tokio::task::JoinHandle<TcpListener>,
}

impl Probe {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(30), async {
                let (stream, _) = listener.accept().await.unwrap();
                serve_get(stream).await;
            })
            .await
            .expect("no complete loopback request within 30 seconds");
            listener.into_std().unwrap()
        });
        Self { port, server }
    }

    pub fn command(&self) -> String {
        let port = self.port;
        format!(
            "$c=(Invoke-WebRequest -UseBasicParsing http://127.0.0.1:{port}/).Content; if ($c -is [byte[]]) {{ [Console]::Write([Text.Encoding]::UTF8.GetString($c)) }} else {{ [Console]::Write($c) }}"
        )
    }

    pub async fn finish(self) -> TcpListener {
        let listener = self.server.await.unwrap();
        assert_no_connection(&listener);
        listener
    }
}

// Check the nonblocking backlog directly. An extra connection counts even
// when it sent no data or arrived just before the command finished.
pub fn assert_no_connection(listener: &TcpListener) {
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

// Windows can accept a socket before the first request byte arrives.
// Wait for the complete headers before replying, even across partial reads.
pub async fn serve_get(mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut request = [0; 4096];
    let mut used = 0;
    while !request[..used].ends_with(b"\r\n\r\n") {
        assert!(used < request.len(), "loopback request headers too large");
        let n = stream.read(&mut request[used..]).await.unwrap();
        assert_ne!(n, 0, "client closed before completing the request");
        used += n;
    }
    assert!(request[..used].starts_with(b"GET / HTTP/1."));
    stream
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\nConnection: close\r\n\r\nmxc-network-ok",
        )
        .await
        .unwrap();
}
