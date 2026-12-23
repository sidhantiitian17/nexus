//! Everything here talks to fake servers on loopback, over real TLS with a
//! certificate authority made for the test. `Net::resolve` has no real
//! lookup in test builds, so no test can reach Upstox.

use super::wire::{base64, parse_frame, ws_accept, API_ENDPOINTS, API_HOST};
use super::*;
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING as ALG};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::AtomicUsize;

const CANARY: &str = "CANARY-token-9f3a7c51e2";
const FEED_HOST: &str = "feed.upstox.com";
const KEY: &str = "NSE_EQ|INE002A01018";
const KEY2: &str = "NSE_EQ|INE839G01010";
const TS: u64 = 1_766_460_000_000;

type Peer = StreamOwned<ServerConnection, TcpStream>;

// ------------------------------------------------- test certificates

fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    let mut out = vec![tag];
    match body.len() {
        n @ 0..=127 => out.push(n as u8),
        n @ 128..=255 => out.extend_from_slice(&[0x81, n as u8]),
        n => out.extend_from_slice(&[0x82, (n >> 8) as u8, n as u8]),
    }
    out.extend(body);
    out
}

struct Authority {
    key: Vec<u8>,
}

fn key_pair(pkcs8: &[u8]) -> EcdsaKeyPair {
    EcdsaKeyPair::from_pkcs8(&ALG, pkcs8, &SystemRandom::new()).unwrap()
}

fn new_key() -> Vec<u8> {
    let doc = EcdsaKeyPair::generate_pkcs8(&ALG, &SystemRandom::new()).unwrap();
    doc.as_ref().to_vec()
}

fn name(cn: &str) -> Vec<u8> {
    let attr = der(0x30, &[&[6, 3, 0x55, 4, 3], &der(0x0c, &[cn.as_bytes()])]);
    der(0x30, &[&der(0x31, &[&attr])])
}

fn cert(subject: &str, subject_key: &[u8], ext: &[u8], ca: &[u8]) -> Vec<u8> {
    const SIG: [u8; 12] = [0x30, 10, 6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2];
    const EC: [u8; 21] = [
        0x30, 19, 6, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1, 6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3,
        1, 7,
    ];
    let public = key_pair(subject_key);
    let tbs = der(
        0x30,
        &[
            &[0xa0, 3, 2, 1, 2, 2, 1, 1],
            &SIG,
            &name("Nexus Test CA"),
            &der(
                0x30,
                &[
                    &der(0x17, &[b"200101000000Z"]),
                    &der(0x17, &[b"491231000000Z"]),
                ],
            ),
            &name(subject),
            &der(0x30, &[&EC, &der(3, &[&[0], public.public_key().as_ref()])]),
            &der(0xa3, &[&der(0x30, &[ext])]),
        ],
    );
    let sig = key_pair(ca).sign(&SystemRandom::new(), &tbs).unwrap();
    der(0x30, &[&tbs, &SIG, &der(3, &[&[0], sig.as_ref()])])
}

impl Authority {
    fn new() -> Self {
        Self { key: new_key() }
    }
    fn root(&self) -> CertificateDer<'static> {
        // basicConstraints, critical, CA:TRUE
        let value = der(4, &[&[0x30, 3, 1, 1, 0xff]]);
        let ext = der(0x30, &[&[6, 3, 0x55, 0x1d, 0x13, 1, 1, 0xff], &value]);
        cert("Nexus Test CA", &self.key, &ext, &self.key).into()
    }
    #[allow(deprecated)] // see tls_config
    fn server(&self, host: &str) -> Arc<ServerConfig> {
        let key = new_key();
        let names = der(0x30, &[&der(0x82, &[host.as_bytes()])]);
        let ext = der(0x30, &[&[6, 3, 0x55, 0x1d, 0x11], &der(4, &[&names])]);
        let leaf = cert(host, &key, &ext, &self.key);
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key));
        let cfg = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![leaf.into()], key)
            .unwrap();
        Arc::new(cfg)
    }
}

// ------------------------------------------------------- fake servers

type Handler = Box<dyn Fn(&mut Peer, &str, usize) + Send + Sync>;

struct Fake {
    addr: SocketAddr,
    /// Everything any client sent, after decryption.
    got: Arc<Mutex<Vec<u8>>>,
    /// TCP connections, whether or not TLS succeeded.
    opened: Arc<AtomicUsize>,
    hits: Arc<AtomicUsize>,
}

impl Fake {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.got.lock().unwrap()).into_owned()
    }
}

/// `handler` gets the connection, the request head and the hit number.
fn fake(tls: Arc<ServerConfig>, handler: Handler) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let f = Fake {
        addr: listener.local_addr().unwrap(),
        got: Default::default(),
        opened: Default::default(),
        hits: Default::default(),
    };
    let (got, opened, hits) = (f.got.clone(), f.opened.clone(), f.hits.clone());
    let handler = Arc::new(handler);
    std::thread::spawn(move || {
        for sock in listener.incoming().flatten() {
            opened.fetch_add(1, Ordering::SeqCst);
            let (tls, got, hits, handler) =
                (tls.clone(), got.clone(), hits.clone(), handler.clone());
            std::thread::spawn(move || {
                let _ = sock.set_read_timeout(Some(Duration::from_secs(20)));
                let mut s = StreamOwned::new(ServerConnection::new(tls).unwrap(), sock);
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let mut b = [0u8; 1];
                    match s.read(&mut b) {
                        Ok(1) => head.push(b[0]),
                        _ => return,
                    }
                }
                got.lock().unwrap().extend_from_slice(&head);
                let n = hits.fetch_add(1, Ordering::SeqCst);
                handler(&mut s, &String::from_utf8_lossy(&head), n);
            });
        }
    });
    f
}

fn answer(s: &mut Peer, status: &str, extra: &str, body: &str) {
    let _ = s.write_all(
        format!(
            "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
    let _ = s.flush();
}

/// Search and quote replies in the documented shape; `authorize` answers the
/// third endpoint.
fn api(tls: Arc<ServerConfig>, authorize: Handler) -> Fake {
    let calls = AtomicUsize::new(0);
    fake(
        tls,
        Box::new(move |s, head, _| {
            if head.starts_with("GET /v2/instruments/search?") {
                let rows = json!({"status":"success","data":[
                    {"segment":"BSE_EQ","instrument_key":"BSE_EQ|INE002A01018","trading_symbol":"RELIANCE","tick_size":5.0,"lot_size":1},
                    {"segment":"NSE_EQ","instrument_key":KEY,"trading_symbol":"RELIANCE","tick_size":10.0,"lot_size":1},
                    {"segment":"NSE_EQ","instrument_key":KEY2,"trading_symbol":"JOCIL","tick_size":5.0,"lot_size":1},
                ]});
                answer(s, "200 OK", "", &rows.to_string());
            } else if head.starts_with("GET /v3/market-quote/quotes?") {
                let rows = json!({"status":"success","data":{
                    "NSE_EQ:RELIANCE":{"instrument_token":KEY,"last_price":1420.5,"prev_close_price":1410.0,"lower_circuit_limit":1269.0,"upper_circuit_limit":1551.0},
                    "NSE_EQ:JOCIL":{"instrument_token":KEY2,"last_price":150.05,"prev_close_price":149.0},
                }});
                // Chunked, to exercise that path as well.
                let body = rows.to_string();
                let (a, b) = body.split_at(40);
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n",
                    a.len(),
                    b.len()
                );
                let _ = s.flush();
            } else {
                authorize(s, head, calls.fetch_add(1, Ordering::SeqCst));
            }
        }),
    )
}

fn grant(uri: &'static str) -> Handler {
    Box::new(move |s, _, _| {
        let body = json!({"status":"success","data":{"authorized_redirect_uri":uri}});
        answer(s, "200 OK", "", &body.to_string());
    })
}

const GOOD_URI: &str =
    "wss://feed.upstox.com/market-data-feeder/v3/upstox-developer-api/feeds?requestId=r1&code=c1";

fn upgrade(s: &mut Peer, head: &str) {
    let key = head
        .lines()
        .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
        .unwrap();
    let _ = write!(
        s,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        ws_accept(key)
    );
    let _ = s.flush();
}

fn frame(b0: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![b0];
    match payload.len() {
        n @ 0..=125 => out.push(n as u8),
        n => {
            out.push(126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
    out
}

fn put(s: &mut Peer, bytes: &[u8]) {
    let _ = s.write_all(bytes);
    let _ = s.flush();
}

/// Reads one masked client frame.
fn client(s: &mut Peer) -> Option<(u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).ok()?;
    assert!(h[1] & 0x80 != 0, "client frames must be masked");
    let mut len = usize::from(h[1] & 0x7f);
    if len == 126 {
        let mut b = [0u8; 2];
        s.read_exact(&mut b).ok()?;
        len = usize::from(u16::from_be_bytes(b));
    }
    let mut mask = [0u8; 4];
    s.read_exact(&mut mask).ok()?;
    let mut data = vec![0u8; len];
    s.read_exact(&mut data).ok()?;
    for (i, b) in data.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Some((h[0] & 0x0f, data))
}

/// Holds the connection open until the client goes away.
fn hold(s: &mut Peer) {
    while client(s).is_some() {}
}

/// A socket server that records the subscription and runs `script`.
fn socket(
    tls: Arc<ServerConfig>,
    script: impl Fn(&mut Peer, usize) + Send + Sync + 'static,
) -> Fake {
    let seen: Arc<Mutex<Vec<u8>>> = Default::default();
    let sub = seen.clone();
    let mut f = fake(
        tls,
        Box::new(move |s, head, n| {
            sub.lock().unwrap().extend_from_slice(head.as_bytes());
            upgrade(s, head);
            let (op, data) = client(s).unwrap();
            assert_eq!(op, 2, "the docs ask for a binary subscribe frame");
            sub.lock().unwrap().extend_from_slice(&data);
            script(s, n);
        }),
    );
    f.got = seen;
    f
}

// ------------------------------------------------------ fake messages

fn varint(mut n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while n > 0x7f {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
    out
}

fn num(field: u64, n: u64) -> Vec<u8> {
    [varint(field << 3), varint(n)].concat()
}
fn dbl(field: u64, x: f64) -> Vec<u8> {
    [varint(field << 3 | 1), x.to_le_bytes().to_vec()].concat()
}
fn sub(field: u64, b: &[u8]) -> Vec<u8> {
    [varint(field << 3 | 2), varint(b.len() as u64), b.to_vec()].concat()
}

fn ltpc(price: f64, ts: u64, qty: u64, close: f64) -> Vec<u8> {
    // Field 9 is unknown to us and must be skipped.
    [
        dbl(1, price),
        num(2, ts),
        num(3, qty),
        dbl(4, close),
        dbl(9, 1.5),
    ]
    .concat()
}

fn entry(key: &str, ltpc: &[u8]) -> Vec<u8> {
    let feed = [sub(1, ltpc), num(4, 0)].concat();
    sub(2, &[sub(1, key.as_bytes()), sub(2, &feed)].concat())
}

fn quote(key: &str, price: f64, ts: u64, qty: u64) -> Vec<u8> {
    let close = if key == KEY { 1410.0 } else { 149.0 };
    [
        num(1, 1),
        entry(key, &ltpc(price, ts, qty, close)),
        num(3, ts),
    ]
    .concat()
}

fn market(segment: &str, status: u64) -> Vec<u8> {
    let e = [sub(1, segment.as_bytes()), num(2, status)].concat();
    [num(1, 2), sub(4, &sub(1, &e))].concat()
}

fn tick(symbol: &str, paise: u64, qty: u64, ts: u64) -> FeedTick {
    FeedTick {
        symbol: symbol.into(),
        price_minor: paise,
        volume: qty,
        exchange_ts_ms: ts,
    }
}

// ------------------------------------------------------------- helpers

struct Rig {
    ca: Authority,
    api: Option<Fake>,
    ws: Option<Fake>,
}

impl Rig {
    fn new(authorize: Handler, script: impl Fn(&mut Peer, usize) + Send + Sync + 'static) -> Self {
        let ca = Authority::new();
        let api = Some(api(ca.server(API_HOST), authorize));
        let ws = Some(socket(ca.server(FEED_HOST), script));
        Self { ca, api, ws }
    }
    fn cfg(&self) -> UpstoxConfig {
        let mut cfg = UpstoxConfig::new(CANARY.into()).unwrap();
        cfg.timeout = Duration::from_secs(3);
        cfg.idle = Duration::from_secs(5);
        cfg.backoff = Duration::from_millis(5);
        let hosts = [
            (API_HOST, self.api.as_ref().unwrap().addr),
            (FEED_HOST, self.ws.as_ref().unwrap().addr),
        ];
        cfg.net = Some(Net::for_test(cfg.timeout, self.ca.root(), &hosts));
        cfg
    }
    fn api(&self) -> &Fake {
        self.api.as_ref().unwrap()
    }
    fn ws(&self) -> &Fake {
        self.ws.as_ref().unwrap()
    }
}

fn one() -> Vec<String> {
    vec!["RELIANCE".into()]
}

/// Polls until `done`, failing rather than hanging.
fn until(
    live: &mut UpstoxLive,
    mut done: impl FnMut(&Result<FeedTick, String>) -> bool,
) -> Vec<Result<FeedTick, String>> {
    let end = Instant::now() + Duration::from_secs(15);
    let mut all = Vec::new();
    while Instant::now() < end {
        if let Some(item) = live.poll(100) {
            let stop = done(&item);
            all.push(item);
            if stop {
                return all;
            }
        }
    }
    panic!("not seen in time: {all:?} {:?}", live.health());
}

fn wait_health(live: &UpstoxLive, ok: impl Fn(&Health) -> bool) -> Health {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        let h = live.health();
        if ok(&h) {
            return h;
        }
        assert!(Instant::now() < end, "health never matched: {h:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

// --------------------------------------------------------------- tests

#[test]
fn two_quotes_arrive_as_exact_ticks() {
    let rig = Rig::new(grant(GOOD_URI), |s, _| {
        put(s, &frame(0x82, &market("NSE_EQ", 2)));
        // Two instruments in one message, split into fragments with a ping
        // in the middle.
        let both = [quote(KEY, 1420.5, TS, 7), quote(KEY2, 150.05, TS + 1, 3)].concat();
        let (a, b) = both.split_at(21);
        put(s, &frame(0x02, a));
        put(s, &frame(0x89, b"hi"));
        put(s, &frame(0x80, b));
        assert_eq!(client(s), Some((0xA, b"hi".to_vec())));
        hold(s);
    });
    let symbols = vec!["RELIANCE".to_string(), "JOCIL".into()];
    let mut live = UpstoxLive::connect(&symbols, rig.cfg()).unwrap();
    let mut n = 0;
    let got = until(&mut live, |_| {
        n += 1;
        n == 2
    });
    assert_eq!(
        got,
        vec![
            Ok(tick("RELIANCE", 142_050, 7, TS)),
            Ok(tick("JOCIL", 15_005, 3, TS + 1))
        ]
    );
    assert_eq!(live.poll(10), None);
    let h = live.health();
    assert_eq!(h.market_status.as_deref(), Some("NORMAL_OPEN"));
    assert_eq!(h.layout, Layout::Confirmed);
    assert!(!live.is_stale("RELIANCE") && live.is_stale("OTHER"));
    // Real limits where given, a 2% band around the close where not.
    let ins = live.instruments();
    let row = |i: &Instrument| {
        (
            i.symbol.clone(),
            i.tick_paise,
            i.lot,
            i.lower_circuit_paise,
            i.upper_circuit_paise,
        )
    };
    assert_eq!(row(&ins[0]), ("JOCIL".into(), 5, 1, 14_602, 15_198));
    assert_eq!(row(&ins[1]), ("RELIANCE".into(), 10, 1, 126_900, 155_100));
    // Smallest mode, both keys.
    let sent = rig.ws().text();
    let body = &sent[sent.find("\r\n\r\n").unwrap() + 4..];
    let v: Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        (&v["method"], &v["data"]["mode"]),
        (&json!("sub"), &json!("ltpc"))
    );
    assert_eq!(v["data"]["instrumentKeys"], json!([KEY2, KEY]));
}

#[test]
fn the_token_shows_up_only_in_the_header_at_the_api_host() {
    let rig = Rig::new(grant(GOOD_URI), |s, n| {
        put(s, &frame(0x82, &quote(KEY, 1420.5, TS + n as u64, 7)));
        put(s, &frame(0x82, b"\xff\xff"));
        if n > 0 {
            hold(s);
        }
    });
    let cfg = rig.cfg();
    let mut shown = format!("{cfg:?} {:#?}", cfg);
    let mut live = UpstoxLive::connect(&one(), cfg).unwrap();
    let mut n = 0;
    for item in until(&mut live, |i| {
        n += usize::from(i.is_err());
        n >= 3
    }) {
        shown += &format!("{item:?}");
    }
    shown += &format!("{live:?} {:?} {:?}", live.health(), live.instruments());
    shown += &format!("{:?}", self_check(&one(), rig.cfg(), 2));
    let half = &CANARY[7..];
    assert!(!shown.contains(half), "{shown}");
    assert!(!rig.ws().text().contains(half));
    assert!(rig.ws().hits.load(Ordering::SeqCst) >= 2);
    let mut headers = 0;
    for line in rig.api().text().lines().filter(|l| l.contains(half)) {
        assert_eq!(line, format!("Authorization: Bearer {CANARY}"));
        headers += 1;
    }
    assert_eq!(headers, rig.api().hits.load(Ordering::SeqCst));
}

#[test]
fn a_redirect_is_refused_and_its_target_hears_nothing() {
    let target = fake(Authority::new().server(API_HOST), grant(GOOD_URI));
    let to = format!("Location: https://127.0.0.1:{}/x\r\n", target.addr.port());
    let rig = Rig::new(
        Box::new(move |s, _, _| answer(s, "302 Found", &to, "")),
        |_, _| {},
    );
    let mut live = UpstoxLive::connect(&one(), rig.cfg()).unwrap();
    let h = wait_health(&live, |h| h.stopped.is_some());
    assert_eq!(h.stopped.as_deref(), Some(wire::REDIRECT_REFUSED));
    until(&mut live, |i| *i == Err(wire::REDIRECT_REFUSED.into()));
    assert_eq!(target.opened.load(Ordering::SeqCst), 0);
    assert_eq!(rig.ws().opened.load(Ordering::SeqCst), 0);
}

#[test]
fn socket_addresses_off_the_domain_are_refused() {
    let token = Token::new(CANARY.into()).unwrap();
    let ok = |u: &str| SocketUrl::check(u, &token).map(|u| u.host);
    assert_eq!(ok(GOOD_URI).unwrap(), FEED_HOST);
    assert_eq!(ok("wss://a.b.upstox.com:443/x").unwrap(), "a.b.upstox.com");
    for bad in [
        "ws://feed.upstox.com/x",
        "https://feed.upstox.com/x",
        "wss://feed.upstox.com:8443/x",
        "wss://evil-upstox.com/x",
        "wss://upstox.com.evil.com/x",
        "wss://feed.upstox.com.evil.com/x",
        "wss://upstox.com@evil.com/x",
        "wss://user:pw@feed.upstox.com/x",
        "wss://evil.com\\@feed.upstox.com/x",
        "wss://evil.com#.upstox.com/x",
        "wss://evil.com/.upstox.com",
        "wss://evil.com?.upstox.com",
        "wss://127.0.0.1/x",
        "wss://[::1]/x",
        "wss://2130706433/x",
        "wss://upstox.com/x",
        "wss://.upstox.com/x",
        "wss://a..upstox.com/x",
        "wss://feed.upstox.com./x",
        "wss://feed.upst\u{43e}x.com/x",
        "wss://feed.upstox.com/x y",
        "wss://feed.upstox.com/x\r\nA: b",
        "wss://feed.upstox.com/?t=CANARY-token-9f3a7c51e2",
        "",
    ] {
        assert_eq!(ok(bad), Err(wire::SOCKET_REFUSED.into()), "{bad:?}");
    }
    // End to end: refused, stopped, and nothing dialled.
    let rig = Rig::new(grant("wss://upstox.com.evil.com/x"), |_, _| {});
    let live = UpstoxLive::connect(&one(), rig.cfg()).unwrap();
    let h = wait_health(&live, |h| h.stopped.is_some());
    assert_eq!(h.stopped.as_deref(), Some(wire::SOCKET_REFUSED));
    assert_eq!(rig.ws().opened.load(Ordering::SeqCst), 0);
}

#[test]
fn a_bad_certificate_is_refused_before_the_token_is_sent() {
    // Signed by a stranger.
    let mut rig = Rig::new(grant(GOOD_URI), |_, _| {});
    rig.api = Some(api(Authority::new().server(API_HOST), grant(GOOD_URI)));
    let err = UpstoxLive::connect(&one(), rig.cfg()).unwrap_err();
    assert_eq!(err, "UPSTOX_TLS_REFUSED");
    assert_eq!(rig.api().text(), "");
    // Signed by the right authority for another name.
    rig.api = Some(api(rig.ca.server("api.evil.com"), grant(GOOD_URI)));
    let err = UpstoxLive::connect(&one(), rig.cfg()).unwrap_err();
    assert_eq!(err, "UPSTOX_TLS_REFUSED");
    assert_eq!(rig.api().text(), "");
    // The same rule for the socket.
    let mut rig = Rig::new(grant(GOOD_URI), |_, _| {});
    rig.ws = Some(socket(rig.ca.server("other.upstox.com"), |_, _| {}));
    let live = UpstoxLive::connect(&one(), rig.cfg()).unwrap();
    wait_health(&live, |h| {
        h.last_fault.as_deref() == Some("UPSTOX_TLS_REFUSED")
    });
    assert_eq!(rig.ws().text(), "");
}

#[test]
fn a_refused_token_stops_for_good() {
    for status in ["401 Unauthorized", "403 Forbidden"] {
        let rig = Rig::new(
            Box::new(move |s, _, _| answer(s, status, "", CANARY)),
            |_, _| {},
        );
        let mut live = UpstoxLive::connect(&one(), rig.cfg()).unwrap();
        wait_health(&live, |h| h.stopped.is_some());
        let before = rig.api().hits.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(rig.api().hits.load(Ordering::SeqCst), before);
        assert_eq!(live.poll(0), Some(Err(STALE.into())));
        for _ in 0..3 {
            assert_eq!(live.poll(0), Some(Err(wire::TOKEN_REFUSED.into())));
        }
    }
}

#[test]
fn a_socket_that_keeps_refusing_stops_after_three() {
    let mut rig = Rig::new(grant(GOOD_URI), |_, _| {});
    rig.ws = Some(fake(
        rig.ca.server(FEED_HOST),
        Box::new(|s, _, _| answer(s, "403 Forbidden", "", "")),
    ));
    let live = UpstoxLive::connect(&one(), rig.cfg()).unwrap();
    let h = wait_health(&live, |h| h.stopped.is_some());
    assert_eq!(h.stopped.as_deref(), Some(wire::TOKEN_REFUSED));
    assert_eq!(rig.ws().hits.load(Ordering::SeqCst), 3);
}

#[test]
fn a_false_or_redirecting_upgrade_is_refused() {
    let cases = [
        (
            "101 Switching Protocols",
            "Sec-WebSocket-Accept: AAAA\r\n",
            "UPSTOX_PROTOCOL",
        ),
        ("101 Switching Protocols", "", "UPSTOX_PROTOCOL"),
        (
            "302 Found",
            "Location: wss://evil.com/\r\n",
            wire::REDIRECT_REFUSED,
        ),
        ("200 OK", "", "UPSTOX_HTTP"),
    ];
    for (status, extra, want) in cases {
        let mut rig = Rig::new(grant(GOOD_URI), |_, _| {});
        rig.ws = Some(fake(
            rig.ca.server(FEED_HOST),
            Box::new(move |s, _, _| answer(s, status, extra, "")),
        ));
        let live = UpstoxLive::connect(&one(), rig.cfg()).unwrap();
        let h = wait_health(&live, |h| h.last_fault.is_some());
        assert_eq!(h.last_fault.as_deref(), Some(want), "{status} {extra}");
    }
}

#[test]
fn a_drop_marks_stale_at_once_then_reconnects() {
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let rig = Rig::new(grant(GOOD_URI), move |s, n| {
        if n == 0 {
            put(s, &frame(0x82, &quote(KEY, 1420.5, TS, 7)));
            let _ = client(s); // our own ping
            put(s, &frame(0x82, &quote(KEY, 1420.6, TS + 1, 7)));
            put(s, &frame(0x88, &[]));
            return;
        }
        let _ = wait.lock().unwrap().recv();
        put(s, &frame(0x82, &quote(KEY, 1421.0, TS + 9, 1)));
        hold(s);
    });
    let mut cfg = rig.cfg();
    cfg.idle = Duration::from_millis(600);
    let mut live = UpstoxLive::connect(&one(), cfg).unwrap();
    assert_eq!(
        until(&mut live, |_| true),
        vec![Ok(tick("RELIANCE", 142_050, 7, TS))]
    );
    // The second tick is never collected, so the drop throws it away.
    wait_health(&live, |h| h.reconnects == 1);
    assert!(live.is_stale("RELIANCE"));
    assert_eq!(live.poll(0), Some(Err(STALE.into())));
    assert_eq!(live.poll(0), None);
    go.send(()).unwrap();
    assert_eq!(
        until(&mut live, |_| true),
        vec![Ok(tick("RELIANCE", 142_100, 1, TS + 9))]
    );
    assert!(!live.is_stale("RELIANCE"));
    assert_eq!(live.health().dropped, 1);
}

#[test]
fn a_stalled_server_is_left() {
    // Stalls after the upgrade.
    let rig = Rig::new(grant(GOOD_URI), |_, _| {
        std::thread::sleep(Duration::from_secs(5));
    });
    let mut cfg = rig.cfg();
    cfg.idle = Duration::from_millis(300);
    let live = UpstoxLive::connect(&one(), cfg).unwrap();
    wait_health(&live, |h| h.last_fault.as_deref() == Some("UPSTOX_STALLED"));
    let started = Instant::now();
    drop(live);
    assert!(started.elapsed() < Duration::from_secs(2));
    // Drips a reply one byte at a time: the limit covers the whole request.
    let rig = Rig::new(
        Box::new(|s, _, _| {
            for _ in 0..200 {
                put(s, b"H");
                std::thread::sleep(Duration::from_millis(50));
            }
        }),
        |_, _| {},
    );
    let mut cfg = rig.cfg();
    let addr = rig.api().addr;
    cfg.net = Some(Net::for_test(
        Duration::from_millis(800),
        rig.ca.root(),
        &[(API_HOST, addr)],
    ));
    let live = UpstoxLive::connect(&one(), cfg).unwrap();
    wait_health(&live, |h| h.last_fault.as_deref() == Some("UPSTOX_TIMEOUT"));
}

#[test]
fn oversized_and_broken_frames_end_the_connection() {
    let mut huge = vec![0x82, 127];
    huge.extend_from_slice(&(wire::MAX_MESSAGE as u64 + 1).to_be_bytes());
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("oversized", huge),
        ("length bomb", [&[0x82, 127][..], &[0xff; 8]].concat()),
        ("masked", vec![0x82, 0x81, 1, 2, 3, 4, 5]),
        ("reserved bit", vec![0xc2, 0]),
        ("unknown opcode", vec![0x83, 0]),
        ("split ping", vec![0x09, 0]),
        ("stray continuation", vec![0x80, 0]),
        ("nested message", vec![0x02, 0, 0x82, 0]),
        (
            "too many fragments",
            [
                frame(0x02, &[0; 60_000]),
                frame(0x00, &[0; 60_000]).repeat(18),
            ]
            .concat(),
        ),
    ];
    for (what, bytes) in cases {
        let rig = Rig::new(grant(GOOD_URI), move |s, _| {
            put(s, &bytes);
            hold(s);
        });
        let live = UpstoxLive::connect(&one(), rig.cfg()).unwrap();
        let h = wait_health(&live, |h| h.reconnects > 0);
        assert_eq!(h.last_fault.as_deref(), Some("UPSTOX_PROTOCOL"), "{what}");
    }
}

#[test]
fn a_wrong_layout_stops_instead_of_guessing() {
    let rig = Rig::new(grant(GOOD_URI), |s, _| {
        for _ in 0..25 {
            put(s, &frame(0x82, &sub(2, &[0x07])));
        }
        hold(s);
    });
    let live = UpstoxLive::connect(&one(), rig.cfg()).unwrap();
    let h = wait_health(&live, |h| h.stopped.is_some());
    assert_eq!(h.stopped.as_deref(), Some(FORMAT));
    assert_eq!(h.ticks, 0);
}

#[test]
fn decoding_is_exact_and_strict() {
    let one = |b: Vec<u8>| proto::decode(&entry(KEY, &b)).unwrap().quotes.remove(0).1;
    let good = one(ltpc(1420.55, TS, 7, 1410.0)).unwrap();
    assert_eq!((good.price_paise, good.ts_ms, good.qty), (142_055, TS, 7));
    assert_eq!(good.close_paise, Some(141_000));
    // Every whole paisa value survives the trip through a double.
    for p in (1..3_000_000u64)
        .step_by(7)
        .chain([999_999_999, 10_000_000_000])
    {
        assert_eq!(proto::paise(p as f64 / 100.0), Ok(p));
    }
    for bad in [
        1420.555,
        10.001,
        0.0,
        -1.0,
        0.004,
        f64::NAN,
        f64::INFINITY,
        1e12,
        // A price that went through a 32-bit float is not a whole paisa.
        f64::from(2885.35f32),
    ] {
        assert_eq!(proto::paise(bad), Err("UPSTOX_PRICE".into()), "{bad}");
    }
    let err = |b| one(b).unwrap_err();
    assert_eq!(err(num(2, TS)), "UPSTOX_PRICE");
    assert_eq!(err(ltpc(10.0, 0, 1, 9.0)), "UPSTOX_TIME");
    // Seconds instead of milliseconds.
    assert_eq!(err(ltpc(10.0, TS / 1000, 1, 9.0)), "UPSTOX_TIME");
    assert_eq!(err(ltpc(10.0, TS, u64::MAX, 9.0)), "UPSTOX_QTY");
    assert_eq!(err([num(1, 5), num(2, TS)].concat()), "UPSTOX_FRAME_BAD");
    for bad in [
        vec![0x80; 11],                                  // endless varint
        [&[0x08][..], &[0xff; 9], &[0x02]].concat(),     // 65 bits
        vec![0x02, 0x00],                                // field 0
        vec![0x13],                                      // group
        [varint(2 << 3 | 2), varint(u64::MAX)].concat(), // length bomb
        num(2, 5),                                       // feeds as a number
        sub(2, &sub(2, b"")),                            // no key
        sub(2, &sub(1, b"\xff\xfe")),                    // key not text
    ] {
        assert_eq!(
            proto::decode(&bad),
            Err("UPSTOX_FRAME_BAD".into()),
            "{bad:?}"
        );
    }
    // A close-only or other-mode entry is not a price and not an error.
    let other = sub(2, &[sub(1, KEY.as_bytes()), sub(2, &sub(2, b""))].concat());
    let d = proto::decode(&other).unwrap();
    assert_eq!((d.quotes.len(), d.other), (0, 1));
}

#[test]
fn fuzzed_and_truncated_bytes_never_panic() {
    let base = [
        market("NSE_EQ", 2),
        quote(KEY, 1420.5, TS, 7),
        quote(KEY2, 150.05, TS, 3),
    ]
    .concat();
    for n in 0..base.len() {
        let _ = proto::decode(&base[..n]);
        let framed = frame(0x82, &base);
        assert_eq!(parse_frame(&framed[..n]), Ok(None));
    }
    let mut x = 0x1234_5678_9abc_def1u64;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for round in 0..60_000 {
        let mut b = if round % 3 == 0 {
            (0..next() % 80).map(|_| next() as u8).collect()
        } else {
            base.clone()
        };
        for _ in 0..next() % 6 {
            if !b.is_empty() {
                let i = next() as usize % b.len();
                b[i] = next() as u8;
            }
        }
        if let Ok(d) = proto::decode(&b) {
            for (_, q) in d.quotes {
                assert!(q.map_or(true, |q| q.price_paise > 0 && q.ts_ms >= 1_500_000_000_000));
            }
        }
        if let Ok(Some((f, used))) = parse_frame(&b) {
            assert!(used <= b.len() && f.payload.len() < used);
        }
    }
}

#[test]
fn a_full_queue_keeps_the_newest_of_every_symbol() {
    let mut st = State::new(3);
    st.push(tick("QUIET", 5, 1, TS));
    for i in 0..100 {
        st.push(tick("BUSY", 100 + i, 1, TS + i));
        st.push(tick("OTHER", 200 + i, 1, TS + i));
    }
    let left: Vec<_> = st
        .ticks
        .iter()
        .map(|t| (t.symbol.as_str(), t.price_minor))
        .collect();
    assert_eq!(left, [("QUIET", 5), ("BUSY", 199), ("OTHER", 299)]);
    assert_eq!((st.health.dropped, st.health.ticks), (198, 201));
    // An older tick than the last one is not news, nor is a repeat.
    st.push(tick("BUSY", 1, 1, TS));
    st.push(tick("OTHER", 299, 1, TS + 99));
    assert_eq!(st.ticks.len(), 3);
    assert_eq!(st.health.dropped, 199);
}

#[test]
fn backoff_grows_is_bounded_and_spreads() {
    let base = Duration::from_millis(500);
    let at = |f, c| backoff(base, f, c).as_millis();
    assert!((500..750).contains(&at(1, 0)));
    assert!((1000..1500).contains(&at(2, 1)));
    for f in 7..200 {
        assert!((30_000..45_000).contains(&at(f, u64::from(f))));
    }
    assert!(at(u32::MAX, u64::MAX) < 45_000);
    let spread: HashSet<_> = (0..50).map(|c| at(5, c)).collect();
    assert!(spread.len() > 40);
}

#[test]
fn only_listed_paths_can_be_sent() {
    let rig = Rig::new(grant(GOOD_URI), |_, _| {});
    let cfg = rig.cfg();
    let net = cfg.net.unwrap();
    let stop = AtomicBool::new(false);
    for path in [
        "/v2/order/place",
        "/v2/user/profile",
        "/v3/market-quote/quotes/",
        "/v3/market-quote/quotes?x=1",
        "/v3/market-quote/../order",
        "",
    ] {
        let got = net.api_get(path, &[], &cfg.token, &stop);
        assert_eq!(got, Err("UPSTOX_ENDPOINT_REFUSED".into()), "{path}");
    }
    assert_eq!(rig.api().opened.load(Ordering::SeqCst), 0);
    // Every place in a path must be filled, and with one plain name.
    for parts in [
        &[][..],
        &[("{key}", "..")],
        &[("{key}", "")],
        &[("{key}", KEY), ("{to}", "x")],
        &[("{other}", KEY)],
    ] {
        let got = net.api_get(wire::PATH_MINUTES, parts, &cfg.token, &stop);
        assert_eq!(got, Err("UPSTOX_ENDPOINT_REFUSED".into()), "{parts:?}");
    }
    assert_eq!(rig.api().opened.load(Ordering::SeqCst), 0);
    // A symbol cannot smuggle a second parameter or header.
    let query = [("query", "A&b=1\r\nX: y|z")];
    net.api_get(wire::PATH_SEARCH, &query, &cfg.token, &stop)
        .unwrap();
    assert!(rig
        .api()
        .text()
        .starts_with("GET /v2/instruments/search?query=A%26b%3D1%0D%0AX%3A%20y%7Cz HTTP/1.1\r\n"));
}

#[test]
fn the_source_names_no_account_or_order_endpoint() {
    let files = [
        include_str!("../upstox_live.rs"),
        include_str!("wire.rs"),
        include_str!("proto.rs"),
        include_str!("candles.rs"),
    ];
    let all = files.concat();
    let lower = all.to_ascii_lowercase();
    for word in [
        "order",
        "fund",
        "holding",
        "position",
        "profile",
        "portfolio",
        "margin",
        "trade",
        "user",
        "payment",
        "gtt",
        "login",
        "logout",
        "charges",
    ] {
        for lead in ["/", "-"] {
            assert!(!lower.contains(&format!("{lead}{word}")), "{lead}{word}");
        }
    }
    // Every versioned path written anywhere is on the list, and all are GET.
    let written = all
        .split('"')
        .filter(|s| s.starts_with("/v") || s.contains("upstox.com/"));
    for path in written {
        assert!(API_ENDPOINTS.contains(&("GET", path)), "{path}");
    }
    // Two places build a request: the API call and the socket upgrade. One
    // place writes the token header.
    assert_eq!(all.matches(" HTTP/1.1\\r\\n").count(), 2);
    assert_eq!(all.matches("Bearer ").count(), 1);
    for method in ["POST ", "PUT ", "DELETE ", "PATCH "] {
        assert!(!all.contains(method), "{method}");
    }
    // Nothing turns certificate checks off.
    assert!(!lower.contains("dangerous") && !lower.contains("servercertverif"));
}

#[test]
fn unknown_or_odd_symbols_are_refused() {
    let rig = Rig::new(grant(GOOD_URI), |_, _| {});
    let try_it = |s: &[&str]| {
        let s: Vec<String> = s.iter().map(|s| s.to_string()).collect();
        UpstoxLive::connect(&s, rig.cfg()).map(|_| ()).unwrap_err()
    };
    let none: [&str; 0] = [];
    assert_eq!(try_it(&none), SYMBOL);
    assert_eq!(try_it(&["reliance"]), SYMBOL);
    assert_eq!(try_it(&["A|B"]), SYMBOL);
    assert_eq!(try_it(&["JOCIL", "JOCIL"]), SYMBOL);
    assert_eq!(rig.api().opened.load(Ordering::SeqCst), 0);
    // Search answers with RELIANCE and JOCIL rows only.
    assert_eq!(try_it(&["RELI"]), SYMBOL);
}

#[test]
fn self_check_says_plainly_what_it_saw() {
    let rig = Rig::new(grant(GOOD_URI), |s, _| {
        put(s, &frame(0x82, &market("NSE_EQ", 2)));
        put(s, &frame(0x82, &quote(KEY, 1420.5, TS, 7)));
        hold(s);
    });
    let r = self_check(&one(), rig.cfg(), 5);
    assert!(r.ok, "{r:?}");
    let said = r.lines.join("\n");
    assert!(
        said.contains("RELIANCE: Rs 1420.50 at 08:50:00 IST, qty 7"),
        "{said}"
    );
    // Price and close swapped: types match, the comparison must catch it.
    let rig = Rig::new(grant(GOOD_URI), |s, _| {
        put(s, &frame(0x82, &entry(KEY, &ltpc(1410.0, TS, 7, 1420.5))));
        hold(s);
    });
    let r = self_check(&one(), rig.cfg(), 1);
    assert!(!r.ok, "{r:?}");
    // The reason for a failed connection is named, not just "stale".
    let rig = Rig::new(
        Box::new(|s, _, _| answer(s, "404 Not Found", "", "")),
        |_, _| {},
    );
    let r = self_check(&one(), rig.cfg(), 1);
    assert!(
        !r.ok && r.lines.join("\n").contains("wajah: UPSTOX_HTTP"),
        "{r:?}"
    );
    // Connected but silent, as when the market is shut.
    let rig = Rig::new(grant(GOOD_URI), |s, _| hold(s));
    let r = self_check(&one(), rig.cfg(), 1);
    assert!(
        !r.ok && r.lines.join("\n").contains("koi tick nahi aaya"),
        "{r:?}"
    );
}

#[test]
fn the_vault_entry_is_bound_to_the_api_host() {
    let d = tempfile::tempdir().unwrap();
    let put = |host| crate::secret::put_secret(d.path(), SECRET_ID, host, "", CANARY).unwrap();
    assert_eq!(
        UpstoxConfig::from_vault(d.path()).unwrap_err(),
        "SECRET_NOT_FOUND"
    );
    put("upstox.com");
    assert_eq!(
        UpstoxConfig::from_vault(d.path()).unwrap_err(),
        "SECRET_HOST_MISMATCH"
    );
    put(SECRET_HOST);
    UpstoxConfig::from_vault(d.path()).unwrap();
    let audit = std::fs::read_to_string(d.path().join("audit.jsonl")).unwrap();
    assert!(!audit.contains(CANARY) && audit.contains("feed"));
    for bad in ["", "short", "has space in it", "line\r\nbreak-in-it"] {
        assert!(UpstoxConfig::new(bad.into()).is_err(), "{bad:?}");
    }
    assert_eq!(base64(b"any carnal pleas"), "YW55IGNhcm5hbCBwbGVhcw==");
}

/// Candle replies for today and for earlier days; anything else goes on.
fn with_candles(
    minutes: impl Fn(usize) -> (&'static str, Value) + Send + Sync + 'static,
) -> Handler {
    let (go_on, n) = (grant(GOOD_URI), AtomicUsize::new(0));
    Box::new(move |s, head, hit| {
        if head.starts_with("GET /v3/historical-candle/intraday/NSE_EQ%7CINE002A01018/minutes/1 ") {
            let (status, body) = minutes(n.fetch_add(1, Ordering::SeqCst));
            answer(s, status, "", &body.to_string());
        } else if head.starts_with("GET /v3/historical-candle/NSE_EQ%7CINE002A01018/days/1/20") {
            let row = json!([
                "2025-01-01T00:00:00+05:30",
                53.1,
                53.95,
                51.6,
                52.05,
                235519861,
                0
            ]);
            answer(
                s,
                "200 OK",
                "",
                &json!({"data":{"candles":[row]}}).to_string(),
            );
        } else {
            go_on(s, head, hit);
        }
    })
}

fn wait_note(live: &UpstoxLive) -> String {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if let Some(n) = live.note() {
            return n;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no note");
}

#[test]
fn history_comes_once_and_then_only_what_changed() {
    let rig = Rig::new(
        with_candles(|_| {
            let rows = json!([
                ["2025-01-02T09:16:00+05:30", 10.8, 10.9, 10.7, 10.85, 500, 0],
                ["2025-01-02T09:15:00+05:30", 10.75, 10.8, 10.7, 10.8, 900, 0],
            ]);
            (
                "200 OK",
                json!({"status":"success","data":{"candles": rows}}),
            )
        }),
        |s, _| hold(s),
    );
    let live = UpstoxLive::connect(&one(), rig.cfg()).unwrap();
    live.watch_candles_every(Duration::from_millis(20)).unwrap();
    assert_eq!(wait_note(&live), "Asli purane bhaav mil gaye: 1 stock.");
    let got = live.candles();
    assert_eq!(got.len(), 3);
    assert!(got[0].daily && got[0].close == 5_205 && got[0].volume == 235_519_861);
    // 2 January 2025, 09:15 IST; sorted, although the newest came first.
    assert_eq!((got[1].start_ms, got[1].open), (1_735_789_500_000, 1_075));
    assert_eq!(got[2].start_ms - got[1].start_ms, 60_000);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(live.candles(), []);
    let text = rig.api().text();
    assert_eq!(
        text.matches("/days/1/").count(),
        1,
        "earlier days once a day"
    );
}

#[test]
fn trouble_with_history_is_said_once_and_never_touches_the_prices() {
    let odd = |row: Value| {
        let body = json!({"data":{"candles":[row]}});
        candles::parse(&body, "RELIANCE", false).unwrap_err()
    };
    for row in [
        json!(["2025-01-02T09:15:00+00:00", 1.0, 1.0, 1.0, 1.0, 5, 0]),
        json!(["2025-02-30T09:15:00+05:30", 1.0, 1.0, 1.0, 1.0, 5, 0]),
        json!(["2025-01-02T09:15:00+05:30", 1.0, 0.9, 1.0, 1.0, 5, 0]),
        json!(["2025-01-02T09:15:00+05:30", 1.0, 1.0, 1.0, 1.0, -5, 0]),
        json!(["2025-01-02T09:15:00+05:30", 1.0, 1.0]),
    ] {
        assert_eq!(odd(row), "UPSTOX_CANDLE_BAD");
    }
    for (status, code) in [
        ("403 Forbidden", "UPSTOX_TOKEN_REFUSED"),
        ("500 Oops", "UPSTOX_HTTP"),
    ] {
        let rig = Rig::new(with_candles(move |_| (status, json!({}))), |s, _| {
            put(s, &frame(0x82, &quote(KEY, 1420.5, TS, 7)));
            hold(s);
        });
        let mut live = UpstoxLive::connect(&one(), rig.cfg()).unwrap();
        live.watch_candles_every(Duration::from_millis(20)).unwrap();
        let said = wait_note(&live);
        assert!(said.contains(code) && !said.contains(CANARY), "{said}");
        until(&mut live, |t| t.is_ok());
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(live.note(), None);
        assert_eq!(live.health().stopped, None);
        let asked = rig.api().text().matches("/minutes/1 ").count();
        // A refused token is not tried again; a server error is.
        assert_eq!(asked == 1, status.starts_with("403"), "{asked}");
    }
}
