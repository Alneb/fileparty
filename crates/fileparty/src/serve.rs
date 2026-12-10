//! The accept loop. `axum::serve` sets no timeouts, so a client could hold a connection open
//! forever by sending its headers one byte a minute (slowloris), or stall mid-body. Upstream has
//! `s-thead` (headers within 120 s) and `s-tbody` (no I/O for 128 s closes the socket); this
//! loop gives us both:
//! - `s-thead` → hyper's `header_read_timeout` (HTTP/1; HTTP/2 has its own keep-alive pings);
//! - `s-tbody` → [`Idle`], a socket wrapper that fails a read or write that has made no
//!   progress for that long. Progress in *either* direction resets it, so a slow but moving
//!   download or upload is never cut.
//!
//! - `nc` → a semaphore shared by all listeners: at most that many open connections.
//!
//! Shutdown (Ctrl-C / SIGINT): stop accepting, then wait for the open connections to finish,
//! as `axum::serve`'s graceful shutdown did.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::time::{Instant, Sleep};
use tower::ServiceExt;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub header: Duration,
    pub idle: Option<Duration>,
}

pub async fn serve(
    listener: TcpListener,
    app: Router,
    t: Limits,
    slots: Arc<Semaphore>,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    let graceful = hyper_util::server::graceful::GracefulShutdown::new();
    let mut builder = auto::Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(t.header);
    tokio::pin!(shutdown);
    loop {
        // `nc`: wait for a free slot *before* accepting, so a full server leaves new clients in
        // the kernel backlog instead of accepting and dropping them
        let slot = tokio::select! {
            s = slots.clone().acquire_owned() => s.map_err(io::Error::other)?,
            () = &mut shutdown => break,
        };
        let (sock, peer) = tokio::select! {
            r = listener.accept() => match r {
                Ok(c) => c,
                Err(e) => {
                    // EMFILE and friends: back off instead of spinning, keep serving
                    tracing::warn!("accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            () = &mut shutdown => break,
        };
        let _ = sock.set_nodelay(true);
        let app = app.clone();
        let svc =
            hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
                // what `into_make_service_with_connect_info` did: handlers read the peer from here
                req.extensions_mut().insert(ConnectInfo(peer));
                app.clone().oneshot(req.map(axum::body::Body::new))
            });
        let conn =
            builder.serve_connection_with_upgrades(TokioIo::new(Idle::new(sock, t.idle)), svc);
        let conn = graceful.watch(conn.into_owned());
        tokio::spawn(async move {
            let _slot = slot; // freed when the connection ends
            if let Err(e) = conn.await {
                // timeouts and clients that went away: routine, not worth a warning
                tracing::debug!(%peer, "connection ended: {e}");
            }
        });
    }
    tracing::info!("shutting down: waiting for open connections");
    graceful.shutdown().await;
    Ok(())
}

/// A socket whose reads and writes fail with `TimedOut` once nothing moved for `limit`.
pub struct Idle<S> {
    inner: S,
    limit: Option<Duration>,
    deadline: Pin<Box<Sleep>>,
}

impl<S> Idle<S> {
    pub fn new(inner: S, limit: Option<Duration>) -> Idle<S> {
        let first = limit.unwrap_or(Duration::from_secs(1));
        Idle {
            inner,
            limit,
            deadline: Box::pin(tokio::time::sleep(first)),
        }
    }

    /// After an operation: reset the clock on progress, fail when stuck past the deadline.
    fn track<T>(&mut self, cx: &mut Context<'_>, r: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        let Some(limit) = self.limit else {
            return r;
        };
        match r {
            Poll::Ready(v) => {
                self.deadline.as_mut().reset(Instant::now() + limit);
                Poll::Ready(v)
            }
            Poll::Pending => match self.deadline.as_mut().poll(cx) {
                Poll::Ready(()) => Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "no data moved within s-tbody",
                ))),
                Poll::Pending => Poll::Pending,
            },
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Idle<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let r = Pin::new(&mut self.inner).poll_read(cx, buf);
        self.track(cx, r)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Idle<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.inner).poll_write(cx, buf);
        self.track(cx, r)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let r = Pin::new(&mut self.inner).poll_flush(cx);
        self.track(cx, r)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.inner).poll_write_vectored(cx, bufs);
        self.track(cx, r)
    }
    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test(start_paused = true)]
    async fn idle_fails_only_without_progress() {
        let (a, mut b) = tokio::io::duplex(64);
        let mut idle = Idle::new(a, Some(Duration::from_secs(10)));
        let mut buf = [0u8; 4];
        // a slow but moving peer: 3 bytes, 8 s apart each, is fine
        let writer = tokio::spawn(async move {
            for _ in 0..3 {
                tokio::time::sleep(Duration::from_secs(8)).await;
                b.write_all(b"x").await.unwrap();
            }
            b // keep the peer open but silent
        });
        for _ in 0..3 {
            assert_eq!(idle.read(&mut buf).await.unwrap(), 1);
        }
        let _peer = writer.await.unwrap();
        // then silence: the read fails after the limit
        let t0 = Instant::now();
        let e = idle.read(&mut buf).await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(t0.elapsed() >= Duration::from_secs(10));
    }
}
