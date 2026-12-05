//! [`Http`] that keeps connections open (ureq over rustls), for cloud sync:
//! a sync is several small requests in a row, and a TLS handshake for each,
//! as [`CurlHttp`](super::CurlHttp) does, costs a second apiece far away.

use super::{Error, Http, PAUSED, Request, Response, Result};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Clone)]
pub struct UreqHttp { agent: ureq::Agent }

/// The largest body read back: one object or batch is at most 32 MB.
const MAX_BODY: u64 = 40 * 1024 * 1024;

impl UreqHttp {
    /// `proxy`: `http://host:port` (the system's, which the app reads); None
    /// takes `HTTPS_PROXY` / `ALL_PROXY` from the environment.
    pub fn new(proxy: Option<&str>) -> Self {
        let proxy = match proxy { Some(p) => ureq::Proxy::new(p).ok(), None => ureq::Proxy::try_from_env() };
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(true)
            .proxy(proxy)
            .timeout_connect(Some(Duration::from_secs(15)))
            // Kept between syncs (a pause of a few seconds) to skip a new TLS handshake, 1–2 s through a proxy; one a proxy dropped meanwhile is retried (`send`).
            .max_idle_age(Duration::from_secs(55))
            // Stalled, not slow: a link of 30 KB/s takes minutes over a 4 MB request and must still
            // get there (a 300 s limit on the whole request made a phone fetch the same pictures
            // again and again, stuck at 9%); one that moves nothing for a minute is given up.
            .timeout_per_read(Some(Duration::from_secs(60)))
            .timeout_per_write(Some(Duration::from_secs(60)))
            .timeout_global(Some(Duration::from_secs(3 * 3600)))
            .user_agent(concat!("Quiet/", env!("CARGO_PKG_VERSION")))
            .build();
        UreqHttp { agent: agent.into() }
    }

    /// Plain `http://` allowed too: a local `wrangler dev`.
    pub fn local() -> Self {
        let agent = ureq::Agent::config_builder().http_status_as_error(false).proxy(None).timeout_global(Some(Duration::from_secs(300))).build();
        UreqHttp { agent: agent.into() }
    }
}

impl Http for UreqHttp {
    /// A kept-open connection the server has since closed fails at once:
    /// tried again once on a fresh one. Safe for this API: object uploads
    /// are idempotent and a repeated head move is refused as moved.
    fn send(&self, req: Request) -> Result<Response> { self.send_counted(req, &|_| {}) }

    fn send_counted(&self, req: Request, sent: &dyn Fn(u64)) -> Result<Response> { self.send_maybe(req, sent, None) }

    /// On a thread of its own, so a pause answers at once: bytes already handed to the system
    /// (a slow link drains them for many seconds) are no reason to wait. The request left behind
    /// stops at its next read or write; one that lands all the same is found by the next sync.
    fn send_until(&self, req: Request, sent: &dyn Fn(u64), stop: &Arc<AtomicBool>) -> Result<Response> {
        if stop.load(Ordering::SeqCst) { return Err(Error::Offline(PAUSED.into())) }
        let (me, flag) = (self.clone(), stop.clone());
        let (done_tx, done) = std::sync::mpsc::channel();
        let (went_tx, went) = std::sync::mpsc::channel::<u64>();
        std::thread::Builder::new().name("cloud-request".into()).spawn(move || {
            let r = me.send_maybe(req, &|n| { let _ = went_tx.send(n); }, Some(&*flag));
            let _ = done_tx.send(r);
        }).map_err(|e| Error::Other(e.to_string()))?;
        loop {
            let r = done.recv_timeout(std::time::Duration::from_millis(50));
            for n in went.try_iter() { sent(n) }
            match r {
                Ok(r) => return r,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if stop.load(Ordering::SeqCst) => return Err(Error::Offline(PAUSED.into())),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err(Error::Other("a request thread stopped".into())),
            }
        }
    }
}

impl UreqHttp {
    fn send_maybe(&self, req: Request, sent: &dyn Fn(u64), stop: Option<&AtomicBool>) -> Result<Response> {
        let stale = |r: &Result<Response>| matches!(r, Err(Error::Offline(m)) if m.contains("end of file") || m.contains("reset") || m.contains("broken pipe"));
        let (method, path) = (req.method.clone(), req.url.split_once("://").and_then(|(_, r)| r.find('/').map(|i| r[i..].to_string())).unwrap_or_default());
        let t = web_time::Instant::now();
        let mut r = self.once(req.clone(), sent, stop);
        for _ in 0..2 { if !stale(&r) { break } r = self.once(req.clone(), sent, stop) }
        // `QUIET_CLOUD_TRACE=1`: each request and how long it took, on stderr.
        if std::env::var_os("QUIET_CLOUD_TRACE").is_some() {
            let what = match &r { Ok(x) => x.status.to_string(), Err(e) => e.to_string() };
            eprintln!("[cloud] {method} {} {what} {} ms", path.split('?').next().unwrap_or(""), t.elapsed().as_millis());
        }
        r
    }

    fn once(&self, req: Request, counted: &dyn Fn(u64), stop: Option<&AtomicBool>) -> Result<Response> {
        let halt = || stop.is_some_and(|s| s.load(Ordering::SeqCst));
        if halt() { return Err(Error::Offline(PAUSED.into())) }
        let mut b = ureq::http::Request::builder().method(req.method.as_str()).uri(&req.url);
        for (k, v) in &req.headers { b = b.header(k, v) }
        let sent = match req.body {
            // Read out as it is written to the connection, so a long upload can say how far it has got.
            Some(body) => {
                b = b.header("Content-Length", body.len().to_string());
                let mut reader = Counted { body: std::io::Cursor::new(body), sent: counted, at: 0, stop };
                self.agent.run(b.body(ureq::SendBody::from_reader(&mut reader)).map_err(|e| Error::Other(e.to_string()))?)
            }
            None => self.agent.run(b.body(()).map_err(|e| Error::Other(e.to_string()))?),
        };
        let mut r = sent.map_err(|e| if halt() { Error::Offline(PAUSED.into()) } else { offline(e) })?;
        let status = r.status().as_u16();
        let headers = r.headers().iter().map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string())).collect();
        // Read a piece at a time, to stop between pieces once paused.
        let mut body = vec![];
        let mut from = r.body_mut().with_config().limit(MAX_BODY).reader();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if halt() { return Err(Error::Offline(PAUSED.into())) }
            match std::io::Read::read(&mut from, &mut buf) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(Error::Offline(e.to_string())),
            }
        }
        Ok(Response { status, headers, body })
    }
}

/// A request body that counts what has been read out of it.
struct Counted<'a> { body: std::io::Cursor<Vec<u8>>, sent: &'a dyn Fn(u64), at: u64, stop: Option<&'a AtomicBool> }
impl std::io::Read for Counted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.is_some_and(|s| s.load(Ordering::SeqCst)) { return Err(std::io::Error::other(PAUSED)) }
        let n = self.body.read(buf)?;
        if n > 0 { self.at += n as u64; (self.sent)(self.at) }
        Ok(n)
    }
}

fn offline(e: ureq::Error) -> Error {
    match e {
        ureq::Error::Io(_) | ureq::Error::Timeout(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Tls(_) | ureq::Error::Protocol(_) => Error::Offline(e.to_string()),
        e => Error::Other(e.to_string()),
    }
}
