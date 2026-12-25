use super::*;
use http_body_util::{BodyExt, Limited};
use hyper::{HeaderMap, Method, Version, header::*};

use base64::{Engine, engine::general_purpose::STANDARD};
use hyper::body::{Frame, SizeHint};
use std::{
    pin::Pin,
    task::{Context as TaskContext, Poll},
};
use tokio::{sync::OwnedSemaphorePermit, task::JoinSet};

// The upstream connection and admission slot live exactly as long as its
// downstream response. Dropping a cancelled HTTP/2 stream stops the producer.
pub(super) enum Body {
    Fixed(Option<Bytes>),
    Stream(Box<Stream>),
}

pub(super) struct Stream {
    body: Incoming,
    _driver: JoinSet<Result<(), hyper::Error>>,
    _permit: OwnedSemaphorePermit,
}

impl hyper::body::Body for Body {
    type Data = Bytes;
    type Error = hyper::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        match &mut *self {
            Self::Fixed(data) => Poll::Ready(data.take().map(|b| Ok(Frame::data(b)))),
            Self::Stream(stream) => Pin::new(&mut stream.body).poll_frame(cx),
        }
    }
    fn size_hint(&self) -> SizeHint {
        match self {
            Self::Fixed(data) => SizeHint::with_exact(data.as_ref().map_or(0, |b| b.len() as u64)),
            Self::Stream(stream) => stream.body.size_hint(),
        }
    }
    fn is_end_stream(&self) -> bool {
        match self {
            Self::Fixed(data) => data.is_none(),
            Self::Stream(stream) => stream.body.is_end_stream(),
        }
    }
}

fn upgrading(h: &HeaderMap) -> bool {
    h.get_all(CONNECTION).iter().any(|v| {
        v.to_str().is_ok_and(|s| {
            s.split(',')
                .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
        })
    }) && h.get_all(UPGRADE).iter().count() == 1
        && h[UPGRADE].as_bytes().eq_ignore_ascii_case(b"websocket")
}

fn websocket_accept(h: &HeaderMap) -> Option<String> {
    let key = h.get(SEC_WEBSOCKET_KEY)?.to_str().ok()?;
    if !upgrading(h)
        || h.get_all(SEC_WEBSOCKET_KEY).iter().count() != 1
        || h.get(SEC_WEBSOCKET_VERSION)? != "13"
        || STANDARD.decode(key).ok()?.len() != 16
        || h.contains_key(TRANSFER_ENCODING)
        || h.get(CONTENT_LENGTH).is_some_and(|v| v != "0")
    {
        return None;
    }
    // RFC 6455 requires this exact challenge response.
    let input = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    Some(STANDARD.encode(ring::digest::digest(
        &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
        input.as_bytes(),
    )))
}

fn restore_upgrade(h: &mut HeaderMap) {
    h.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    h.insert(UPGRADE, HeaderValue::from_static("websocket"));
}

pub(super) fn error(status: StatusCode) -> Answer {
    let mut r = Response::new(Body::Fixed(Some(Bytes::from(status.to_string()))));
    *r.status_mut() = status;
    r.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn authority(headers: &HeaderMap) -> Option<String> {
    let mut hosts = headers.get_all(HOST).iter();
    let authority = hosts.next()?.to_str().ok()?;
    if hosts.next().is_some() {
        return None;
    }
    let host = if let Some((host, port)) = authority.split_once(':') {
        if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().ok()? == 0 {
            return None;
        }
        host
    } else {
        authority
    };
    let name = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    locker_core::ingress::hostname(&name).then_some(name)
}

// Route and forward the same origin-form path. Refuse ambiguous separators,
// encoded traversal and double decoding before a more specific rule can be skipped.
fn canonical(path: &str) -> bool {
    if !path.starts_with('/')
        || path.contains("//")
        || path.contains('\\')
        || path.split('/').any(|s| matches!(s, "." | ".."))
    {
        return false;
    }
    for escape in path.split('%').skip(1) {
        let Some(raw) = escape.get(..2) else {
            return false;
        };
        let Ok(byte) = u8::from_str_radix(raw, 16) else {
            return false;
        };
        if byte < 0x80 && byte != b' ' {
            return false;
        }
    }
    true
}

fn strip(headers: &mut HeaderMap) {
    let extra: Vec<_> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|k| k.trim().parse::<HeaderName>().ok())
        .collect();
    for key in extra {
        headers.remove(key);
    }
    for key in [
        "connection",
        "proxy-connection",
        "keep-alive",
        "transfer-encoding",
        "upgrade",
        "trailer",
        "te",
        "proxy-authorization",
        "proxy-authenticate",
    ] {
        headers.remove(key);
    }
}

fn forwarded(headers: &mut HeaderMap, peer: IpAddr, https: bool) {
    let host = headers[HOST].clone();
    strip(headers);
    let spoof: Vec<_> = headers
        .keys()
        .filter(|k| k.as_str().starts_with("x-forwarded-"))
        .cloned()
        .collect();
    for k in spoof {
        headers.remove(k);
    }
    for k in [
        "forwarded",
        "x-real-ip",
        "expect",
        "content-length",
        "x-original-url",
        "x-rewrite-url",
    ] {
        headers.remove(k);
    }
    headers.insert(HOST, host.clone());
    headers.insert("x-forwarded-host", host);
    headers.insert(
        "x-forwarded-proto",
        HeaderValue::from_static(if https { "https" } else { "http" }),
    );
    headers.insert(
        "x-forwarded-for",
        HeaderValue::from_str(&peer.to_string()).unwrap(),
    );
    headers.insert(CONNECTION, HeaderValue::from_static("close"));
}

impl Gateway {
    pub(super) async fn handle(
        &self,
        mut req: HttpRequest<Incoming>,
        ip: IpAddr,
        sni: Option<&str>,
    ) -> Answer {
        if req.version() == Version::HTTP_2 {
            let Some(value) = req
                .uri()
                .authority()
                .and_then(|a| HeaderValue::from_str(a.as_str()).ok())
            else {
                return error(StatusCode::BAD_REQUEST);
            };
            if sni.is_none()
                || req.uri().scheme_str() != Some("https")
                || req.headers().get_all(HOST).iter().count() > 1
                || req.headers().get(HOST).is_some_and(|v| v != value)
            {
                return error(StatusCode::BAD_REQUEST);
            }
            let Some(path) = req.uri().path_and_query().cloned() else {
                return error(StatusCode::BAD_REQUEST);
            };
            req.headers_mut().insert(HOST, value);
            *req.uri_mut() = path.into();
        }
        let Some(host) = authority(req.headers()) else {
            return error(StatusCode::BAD_REQUEST);
        };
        if sni.is_some_and(|s| s != host) {
            return error(StatusCode::MISDIRECTED_REQUEST);
        }
        let uri = req.uri();
        if uri.scheme().is_some()
            || uri.authority().is_some()
            || !canonical(uri.path())
            || matches!(*req.method(), Method::CONNECT | Method::TRACE)
        {
            return error(StatusCode::BAD_REQUEST);
        }
        let accept = if req.headers().contains_key(UPGRADE) {
            let Some(key) = websocket_accept(req.headers())
                .filter(|_| req.version() == Version::HTTP_11 && req.method() == Method::GET)
            else {
                return error(StatusCode::BAD_REQUEST);
            };
            Some(key)
        } else {
            None
        };
        if sni.is_none()
            && let Some(token) = uri.path().strip_prefix("/.well-known/acme-challenge/")
        {
            let value = if self.member.is_some() {
                coordination::certificate(&self.t)
                    .await
                    .ok()
                    .filter(|c| c.until > coordination::now())
                    .and_then(|c| {
                        c.challenges
                            .get(&host)
                            .filter(|(t, _)| t == token)
                            .map(|(_, v)| v.clone())
                    })
            } else {
                self.keys.challenge(&host, token)
            };
            return match value {
                Some(value) if req.method() == Method::GET => {
                    Response::new(Body::Fixed(Some(Bytes::from(value))))
                }
                _ => error(StatusCode::NOT_FOUND),
            };
        }
        let rule = self
            .table
            .read()
            .unwrap()
            .rules
            .iter()
            .find(|r| r.matches(&host, uri.path()))
            .cloned();
        let Some(rule) = rule else {
            return error(StatusCode::NOT_FOUND);
        };
        if sni.is_none() && self.config.redirect_https {
            let port = self.config.https.unwrap().port();
            let suffix = if port == 443 {
                String::new()
            } else {
                format!(":{port}")
            };
            let mut response = error(StatusCode::PERMANENT_REDIRECT);
            let location = format!("https://{host}{suffix}{uri}");
            let Ok(location) = HeaderValue::from_str(&location) else {
                return error(StatusCode::BAD_REQUEST);
            };
            response.headers_mut().insert(LOCATION, location);
            return response;
        }
        let Ok(permit) = self.requests.clone().try_acquire_owned() else {
            return error(StatusCode::SERVICE_UNAVAILABLE);
        };
        let local = self.member.is_none();
        let admitted = if !local && let Some(rate) = rule.route.rate_per_second {
            let action = coordination::Action::debit(&rule.route, ip, rate);
            match coordination::submit(&self.t, action).await {
                Ok(ok) => ok,
                Err(_) => return error(StatusCode::SERVICE_UNAVAILABLE),
            }
        } else {
            true
        };
        let Some(port) = admitted
            .then(|| rule.select(ip, Instant::now(), local))
            .flatten()
        else {
            let mut r = error(StatusCode::TOO_MANY_REQUESTS);
            r.headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from_static("1"));
            return r;
        };
        let websocket = accept.map(|expected| (hyper::upgrade::on(&mut req), expected));
        let (mut head, body) = req.into_parts();
        let data = match Limited::new(body, 2 * 1024 * 1024).collect().await {
            Ok(b) => b.to_bytes(),
            Err(e) if e.is::<http_body_util::LengthLimitError>() => {
                return error(StatusCode::PAYLOAD_TOO_LARGE);
            }
            Err(_) => return error(StatusCode::BAD_REQUEST),
        };
        forwarded(&mut head.headers, ip, sni.is_some());
        head.version = Version::HTTP_11;
        head.extensions.clear();
        if websocket.is_some() {
            restore_upgrade(&mut head.headers);
        }
        let request = HttpRequest::from_parts(head, Full::new(data));
        let mut candidate = Some(port) == rule.canary;
        let stable = &rule.route.service;
        let service = if candidate {
            rule.route.canary.as_deref().unwrap_or(stable)
        } else {
            stable
        };
        let mut stream = self.connect(port, service).await;
        if candidate && stream.is_none() {
            // Only fail over before a request is sent. A non-idempotent request
            // that reached the candidate must never be repeated on the stable app.
            rule.result(false, Instant::now());
            candidate = false;
            stream = self.connect(rule.stable, stable).await;
        }
        let Some(stream) = stream else {
            return error(StatusCode::SERVICE_UNAVAILABLE);
        };
        let response = match timeout(
            Duration::from_secs(12),
            exchange(stream, request, websocket, permit),
        )
        .await
        {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => error(StatusCode::BAD_GATEWAY),
            Err(_) => error(StatusCode::GATEWAY_TIMEOUT),
        };
        if candidate {
            rule.result(!response.status().is_server_error(), Instant::now());
        }
        response
    }

    async fn connect(
        &self,
        port: u16,
        service: &str,
    ) -> Option<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
        let mut peers: Vec<_> = self.t.directory().voters().cloned().collect();
        let count = peers.len();
        if count == 0 {
            return None;
        }
        peers.rotate_left(self.turn.fetch_add(1, Ordering::Relaxed) % count);
        timeout(
            Duration::from_secs(3),
            wire::publication(self.t.clone(), peers, port, Some(service)),
        )
        .await
        .ok()?
        .ok()
    }
}

async fn exchange<I: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    stream: I,
    request: HttpRequest<Full<Bytes>>,
    websocket: Option<(hyper::upgrade::OnUpgrade, String)>,
    permit: OwnedSemaphorePermit,
) -> Result<Answer> {
    let (mut tx, connection) = hyper::client::conn::http1::Builder::new()
        .max_buf_size(32768)
        .handshake(TokioIo::new(stream))
        .await?;
    let mut driver = tokio::task::JoinSet::new();
    driver.spawn(connection.with_upgrades());
    let mut response = tx.send_request(request).await?;
    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        let (down, expected) = websocket.context("unsolicited HTTP upgrade")?;
        ensure!(
            upgrading(response.headers())
                && response
                    .headers()
                    .get(SEC_WEBSOCKET_ACCEPT)
                    .is_some_and(|v| v == &expected),
            "invalid WebSocket response"
        );
        let up = hyper::upgrade::on(&mut response);
        let (mut head, _) = response.into_parts();
        strip(&mut head.headers);
        head.headers.remove(CONTENT_LENGTH);
        restore_upgrade(&mut head.headers);
        tokio::spawn(async move {
            let _slot = permit;
            let _driver = driver;
            if let Ok(Ok((down, up))) = timeout(Duration::from_secs(10), async {
                Ok::<_, hyper::Error>((down.await?, up.await?))
            })
            .await
            {
                let _ =
                    tokio::io::copy_bidirectional(&mut TokioIo::new(down), &mut TokioIo::new(up))
                        .await;
            }
        });
        return Ok(Response::from_parts(head, Body::Fixed(None)));
    }
    let (mut head, body) = response.into_parts();
    ensure!(!head.status.is_informational(), "unexpected HTTP upgrade");
    strip(&mut head.headers);
    head.version = Version::HTTP_11;
    Ok(Response::from_parts(
        head,
        Body::Stream(Box::new(Stream {
            body,
            _driver: driver,
            _permit: permit,
        })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn websocket_requires_a_valid_hop_and_key() {
        let mut h = HeaderMap::new();
        h.insert(UPGRADE, "WebSocket".parse().unwrap());
        h.insert(CONNECTION, "keep-alive, Upgrade".parse().unwrap());
        h.insert(SEC_WEBSOCKET_VERSION, "13".parse().unwrap());
        h.insert(
            SEC_WEBSOCKET_KEY,
            "dGhlIHNhbXBsZSBub25jZQ==".parse().unwrap(),
        );
        assert_eq!(
            websocket_accept(&h).as_deref(),
            Some("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
        );
        h.insert(TRANSFER_ENCODING, "chunked".parse().unwrap());
        assert!(websocket_accept(&h).is_none());
        h.remove(TRANSFER_ENCODING);
        h.append(SEC_WEBSOCKET_KEY, "invalid".parse().unwrap());
        assert!(websocket_accept(&h).is_none());
        h.remove(CONNECTION);
        assert!(!upgrading(&h));
    }

    #[test]
    fn authority_and_paths_are_unambiguous() {
        let mut h = HeaderMap::new();
        assert!(authority(&h).is_none());
        h.insert(HOST, "Desk.Localhost.:8443".parse().unwrap());
        assert_eq!(authority(&h).as_deref(), Some("desk.localhost"));
        h.append(HOST, "crew.localhost".parse().unwrap());
        assert!(authority(&h).is_none());
        for p in [
            "/a//b",
            "/./tickets",
            "/tickets/..",
            "/%2Ftickets",
            "/%74ickets",
            "/a%5cb",
            "/%252e",
            "/a%",
            "/a\\b",
        ] {
            assert!(!canonical(p), "{p}");
        }
        assert!(canonical("/tickets/two%20words"));
    }
    #[test]
    fn drops_connection_extensions_and_rebuilds_peer_metadata() {
        let mut h = HeaderMap::new();
        for (k, v) in [
            ("connection", "keep-alive, x-private"),
            ("x-private", "remove"),
            ("x-forwarded-for", "wrong"),
            ("forwarded", "for=wrong"),
            ("x-forwarded-proto", "http"),
            ("host", "desk.localhost"),
            ("cookie", "keep"),
        ] {
            h.insert(k, HeaderValue::from_static(v));
        }
        forwarded(&mut h, Ipv4Addr::LOCALHOST.into(), true);
        assert_eq!(h["x-forwarded-for"], "127.0.0.1");
        assert_eq!(h["x-forwarded-proto"], "https");
        assert_eq!(h["cookie"], "keep");
        assert!(!h.contains_key("x-private") && !h.contains_key("forwarded"));
    }
}
