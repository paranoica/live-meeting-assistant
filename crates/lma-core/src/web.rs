use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::Stream;
use serde::Deserialize;
use tokio::sync::broadcast::error::RecvError;

use crate::control::Command;
use crate::hub::{Hub, Update};

const PAGE: &str = include_str!("web_page.html");

#[derive(Clone)]
struct AppState {
    hub: Hub,
    token: String,

    commands: Option<tokio::sync::mpsc::Sender<Command>>,

    last_ask: std::sync::Arc<std::sync::Mutex<Option<std::time::Instant>>>,
}

const ASK_GAP: Duration = Duration::from_secs(3);

const ASK_BYTES: usize = 16 * 1024;

#[derive(Deserialize)]
struct Auth {
    t: Option<String>,
}

pub fn new_token() -> String {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).expect("OS random source");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl AppState {
    fn allowed(&self, auth: &Auth) -> bool {
        auth.t.as_deref().is_some_and(|t| same(t, &self.token))
    }
}

pub fn resolve_bind(bind: &str) -> anyhow::Result<Option<IpAddr>> {
    if bind != "auto" {
        let ip: IpAddr = bind.parse().map_err(|e| anyhow::anyhow!("web.bind {bind:?}: {e}"))?;
        anyhow::ensure!(
            !ip.to_canonical().is_unspecified(),
            "web.bind {bind:?}: a phone cannot open this address, use \"auto\" or the address of this computer"
        );
        return Ok(Some(ip));
    }
    Ok(pick_lan(&interfaces()).map(IpAddr::V4))
}

fn interfaces() -> Vec<(String, Ipv4Addr)> {
    lma_platform::net::ipv4_interfaces()
}

fn pick_lan(ifaces: &[(String, Ipv4Addr)]) -> Option<Ipv4Addr> {
    const VIRTUAL: [&str; 16] = [
        "lo",
        "docker",
        "br-",
        "veth",
        "virbr",
        "vboxnet",
        "vmnet",
        "vnet",
        "tun",
        "tap",
        "utun",
        "wg",
        "tailscale",
        "zt",
        "VMware",
        "VirtualBox",
    ];
    ifaces
        .iter()
        .filter(|(name, _)| !VIRTUAL.iter().any(|v| name.starts_with(v)))
        .filter(|(name, _)| !(cfg!(target_os = "macos") && name.starts_with("bridge")))
        .filter_map(|(_, ip)| {
            let o = ip.octets();
            let rank = match o {
                [192, 168, ..] => 0,
                [10, ..] => 1,
                [172, b, ..] if (16..32).contains(&b) => 2,
                _ => return None,
            };
            Some((rank, *ip))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, ip)| ip)
}

pub fn router(
    hub: Hub,
    token: String,
    commands: Option<tokio::sync::mpsc::Sender<Command>>,
) -> Router {
    Router::new()
        .route("/", get(page))
        .route("/events", get(events))
        .route("/ask", post(ask))
        .fallback(|| async { forbidden() })
        .layer(DefaultBodyLimit::max(ASK_BYTES))
        .with_state(AppState { hub, token, commands, last_ask: Default::default() })
}

pub struct Served {
    pub addr: SocketAddr,
    handle: axum_server::Handle<SocketAddr>,
    task: tokio::task::JoinHandle<()>,
}

impl Served {
    pub async fn stop(self) {
        self.handle.shutdown();
        let _ = self.task.await;
    }
}

pub async fn serve(
    addr: SocketAddr,
    hub: Hub,
    token: String,
    tls: Option<&Tls>,
    commands: Option<tokio::sync::mpsc::Sender<Command>>,
) -> anyhow::Result<Served> {
    let app = router(hub, token, commands).into_make_service();
    let tls = match tls {
        Some(t) => Some(
            axum_server::tls_rustls::RustlsConfig::from_pem(t.cert_pem.clone(), t.key_pem.clone())
                .await?,
        ),
        None => None,
    };
    let listener = std::net::TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let handle = axum_server::Handle::new();
    let stopper = handle.clone();
    let task = match tls {
        Some(tls) => {
            let server = axum_server::from_tcp_rustls(listener, tls)?.handle(stopper);
            tokio::spawn(async move { ended(server.serve(app).await) })
        }
        None => {
            let server = axum_server::from_tcp(listener)?.handle(stopper);
            tokio::spawn(async move { ended(server.serve(app).await) })
        }
    };
    Ok(Served { addr, handle, task })
}

fn ended(result: std::io::Result<()>) {
    if let Err(e) = result {
        tracing::error!("web server stopped: {e}");
    }
}

pub struct Tls {
    pub cert_pem: Vec<u8>,
    pub key_pem: Vec<u8>,

    pub fingerprint: String,
}

pub fn load_or_create_tls(dir: &std::path::Path, ip: IpAddr) -> anyhow::Result<Tls> {
    let mut dirs = std::fs::DirBuilder::new();
    dirs.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dirs, 0o700);
    dirs.create(dir)?;
    let (cert_path, key_path, der_path, san_path) =
        (dir.join("cert.pem"), dir.join("key.pem"), dir.join("cert.der"), dir.join("san"));
    let san = ip.to_string();
    let current = std::fs::read_to_string(&san_path).ok();
    if current.as_deref() == Some(san.as_str())
        && let (Ok(cert_pem), Ok(key_pem), Ok(der)) =
            (std::fs::read(&cert_path), std::fs::read(&key_path), std::fs::read(&der_path))
    {
        return Ok(Tls { cert_pem, key_pem, fingerprint: fingerprint(&der) });
    }
    let made = rcgen::generate_simple_self_signed(vec![san.clone(), "localhost".to_owned()])?;
    let der = made.cert.der().to_vec();
    let cert_pem = made.cert.pem().into_bytes();
    let key_pem = made.signing_key.serialize_pem().into_bytes();
    let write = |path: &std::path::Path, bytes: &[u8], mode: u32| -> std::io::Result<()> {
        use std::io::Write;
        let _ = std::fs::remove_file(path);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, mode);
        #[cfg(not(unix))]
        let _ = mode;
        let mut f = opts.open(path)?;
        f.write_all(bytes)
    };
    write(&key_path, &key_pem, 0o600)?;
    write(&cert_path, &cert_pem, 0o644)?;
    write(&der_path, &der, 0o644)?;
    write(&san_path, san.as_bytes(), 0o644)?;
    Ok(Tls { cert_pem, key_pem, fingerprint: fingerprint(&der) })
}

fn fingerprint(der: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

fn forbidden() -> Response {
    harden((StatusCode::FORBIDDEN, "forbidden").into_response())
}

fn harden(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
             connect-src 'self'; frame-ancestors 'none'",
        ),
    );
    r
}

async fn page(State(st): State<AppState>, Query(auth): Query<Auth>) -> Response {
    if !st.allowed(&auth) {
        return forbidden();
    }
    harden(Html(PAGE).into_response())
}

async fn ask(
    State(st): State<AppState>,
    Query(auth): Query<Auth>,
    body: axum::body::Body,
) -> Response {
    if !st.allowed(&auth) {
        return forbidden();
    }
    let Some(commands) = &st.commands else { return forbidden() };
    let Ok(bytes) = axum::body::to_bytes(body, ASK_BYTES).await else {
        return harden((StatusCode::PAYLOAD_TOO_LARGE, "too long").into_response());
    };
    let Some(Command::Question(text)) = Command::question(&String::from_utf8_lossy(&bytes)) else {
        return harden((StatusCode::BAD_REQUEST, "no question").into_response());
    };
    {
        let mut last = st.last_ask.lock().expect("ask gap lock");
        if last.is_some_and(|at| at.elapsed() < ASK_GAP) {
            return harden((StatusCode::TOO_MANY_REQUESTS, "wait a moment").into_response());
        }
        *last = Some(std::time::Instant::now());
    }
    match commands.try_send(Command::PageQuestion(text)) {
        Ok(()) => harden(StatusCode::NO_CONTENT.into_response()),
        Err(_) => harden((StatusCode::SERVICE_UNAVAILABLE, "busy").into_response()),
    }
}

async fn events(State(st): State<AppState>, Query(auth): Query<Auth>) -> Response {
    if !st.allowed(&auth) {
        return forbidden();
    }
    let stream = updates(st.hub);
    harden(
        Sse::new(stream)
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
            .into_response(),
    )
}

fn to_event(u: &Update) -> Event {
    Event::default().data(serde_json::to_string(u).unwrap_or_else(|_| "{}".into()))
}

fn updates(hub: Hub) -> impl Stream<Item = Result<Event, Infallible>> {
    let (state, rx) = hub.subscribe();
    let first = to_event(&Update::Snapshot { state: Box::new(state) });
    futures_util::stream::unfold((Some(first), rx, hub), |(first, mut rx, hub)| async move {
        if let Some(ev) = first {
            return Some((Ok(ev), (None, rx, hub)));
        }
        let ev = match rx.recv().await {
            Ok(u) => to_event(&u),
            Err(RecvError::Lagged(_)) => {
                to_event(&Update::Snapshot { state: Box::new(hub.snapshot()) })
            }
            Err(RecvError::Closed) => return None,
        };
        Some((Ok(ev), (None, rx, hub)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    async fn start() -> (SocketAddr, Hub, String) {
        let hub = Hub::new(3);
        let token = new_token();
        let addr = serve("127.0.0.1:0".parse().unwrap(), hub.clone(), token.clone(), None, None)
            .await
            .unwrap()
            .addr;
        (addr, hub, token)
    }

    fn tls_dir(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("lma-tls-{}-{name}", std::process::id()))
    }

    #[cfg(unix)]
    #[test]
    fn certificate_is_reused_for_the_same_address_and_replaced_for_a_new_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tls_dir("reuse");
        let _ = std::fs::remove_dir_all(&dir);
        let ip: IpAddr = "192.168.0.108".parse().unwrap();
        let a = load_or_create_tls(&dir, ip).unwrap();
        let b = load_or_create_tls(&dir, ip).unwrap();
        assert_eq!(a.fingerprint, b.fingerprint);
        assert_eq!(a.fingerprint.len(), 32 * 3 - 1);
        let key_mode = std::fs::metadata(dir.join("key.pem")).unwrap().permissions().mode() & 0o777;
        assert_eq!(key_mode, 0o600);
        let c = load_or_create_tls(&dir, "10.0.0.2".parse().unwrap()).unwrap();
        assert_ne!(a.fingerprint, c.fingerprint);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn https_page_serves_with_the_generated_certificate() {
        let dir = tls_dir("serve");
        let _ = std::fs::remove_dir_all(&dir);
        let tls = load_or_create_tls(&dir, "127.0.0.1".parse().unwrap()).unwrap();
        let hub = Hub::new(3);
        let token = new_token();
        let addr = serve("127.0.0.1:0".parse().unwrap(), hub, token.clone(), Some(&tls), None)
            .await
            .unwrap()
            .addr;
        let cert = reqwest::Certificate::from_pem(&tls.cert_pem).unwrap();
        let client = reqwest::Client::builder().add_root_certificate(cert).build().unwrap();
        let base = format!("https://127.0.0.1:{}", addr.port());
        assert_eq!(client.get(format!("{base}/?t={token}")).send().await.unwrap().status(), 200);
        assert_eq!(client.get(format!("{base}/?t=nope")).send().await.unwrap().status(), 403);
        let plain = reqwest::get(format!("http://127.0.0.1:{}/?t={token}", addr.port())).await;
        assert!(plain.is_err() || !plain.unwrap().status().is_success());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tokens_are_long_random_and_compared_exactly() {
        let a = new_token();
        assert_eq!(a.len(), 64);
        assert_ne!(a, new_token());
        assert!(same(&a, &a.clone()));
        assert!(!same(&a, &a[..63]));
        assert!(!same(&a, &format!("{}0", &a[..63])) || a.ends_with('0'));
        assert!(!same("", "x"));
    }

    #[test]
    fn lan_pick_prefers_home_network_over_vpn_and_bridges() {
        let v = |n: &str, ip: [u8; 4]| (n.to_owned(), Ipv4Addr::from(ip));
        let ifaces = [
            v("lo", [127, 0, 0, 1]),
            v("utun420", [100, 94, 153, 92]),
            v("docker0", [172, 17, 0, 1]),
            v("br-5934", [172, 18, 0, 1]),
            v("wlan0", [10, 0, 0, 5]),
            v("enp3s0", [192, 168, 0, 108]),
        ];
        assert_eq!(pick_lan(&ifaces), Some(Ipv4Addr::new(192, 168, 0, 108)));
        assert_eq!(pick_lan(&ifaces[..5]), Some(Ipv4Addr::new(10, 0, 0, 5)));
        assert_eq!(pick_lan(&ifaces[..4]), None);
        assert_eq!(pick_lan(&[v("eth0", [172, 31, 255, 1])]), Some(Ipv4Addr::new(172, 31, 255, 1)));
        assert_eq!(pick_lan(&[v("eth0", [172, 32, 0, 1])]), None);
        assert_eq!(pick_lan(&[]), None);
    }

    #[test]
    fn lan_pick_skips_tap_vpns_and_virtual_machine_networks() {
        let v = |n: &str, ip: [u8; 4]| (n.to_owned(), Ipv4Addr::from(ip));
        let hotspot = Ipv4Addr::new(172, 20, 10, 2);
        for (name, ip) in [
            ("tap0", [10, 8, 0, 2]),
            ("vboxnet0", [192, 168, 56, 1]),
            ("vmnet8", [192, 168, 99, 1]),
            ("vnet0", [192, 168, 122, 1]),
        ] {
            assert_eq!(pick_lan(&[v("wlan0", [172, 20, 10, 2]), v(name, ip)]), Some(hotspot));
            assert_eq!(pick_lan(&[v(name, ip)]), None, "{name}");
        }
        let bridge = pick_lan(&[v("bridge100", [192, 168, 64, 1])]);
        assert_eq!(bridge.is_none(), cfg!(target_os = "macos"));
    }

    #[test]
    fn an_address_no_phone_can_open_is_refused() {
        for bind in ["0.0.0.0", "::", "::ffff:0.0.0.0"] {
            let e = resolve_bind(bind).unwrap_err().to_string();
            assert!(e.contains("auto"), "{e}");
        }
        assert!(resolve_bind("192.168.0.5").unwrap().is_some());
    }

    #[test]
    fn lan_pick_skips_windows_virtual_adapters() {
        let v = |n: &str, ip: [u8; 4]| (n.to_owned(), Ipv4Addr::from(ip));
        let ifaces = [
            v("lo", [127, 0, 0, 1]),
            v("VMware Network Adapter VMnet8", [192, 168, 56, 1]),
            v("VirtualBox Host-Only Network", [192, 168, 99, 1]),
            v("Ethernet", [10, 1, 2, 3]),
        ];
        assert_eq!(pick_lan(&ifaces), Some(Ipv4Addr::new(10, 1, 2, 3)));
        assert_eq!(pick_lan(&ifaces[..3]), None);
        assert_eq!(
            pick_lan(&[v("vEthernet (External)", [192, 168, 1, 20])]),
            Some(Ipv4Addr::new(192, 168, 1, 20))
        );
        assert_eq!(pick_lan(&[v("Wi-Fi", [172, 20, 1, 5])]), Some(Ipv4Addr::new(172, 20, 1, 5)));
    }

    #[test]
    fn explicit_bind_parses_and_garbage_does_not() {
        assert_eq!(resolve_bind("127.0.0.1").unwrap(), Some(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(resolve_bind("not-an-ip").is_err());
        assert!(!resolve_bind("auto").unwrap().is_some_and(|ip| ip.is_loopback()));
        assert!(interfaces().iter().any(|(_, ip)| ip.is_loopback()));
    }

    #[tokio::test]
    async fn page_needs_the_token() {
        let (addr, _hub, token) = start().await;
        let c = reqwest::Client::new();
        let base = format!("http://{addr}");
        assert_eq!(c.get(format!("{base}/")).send().await.unwrap().status(), 403);
        assert_eq!(c.get(format!("{base}/?t=wrong")).send().await.unwrap().status(), 403);
        assert_eq!(c.get(format!("{base}/?t=")).send().await.unwrap().status(), 403);
        assert_eq!(c.get(format!("{base}/events")).send().await.unwrap().status(), 403);
        assert_eq!(c.get(format!("{base}/other?t={token}")).send().await.unwrap().status(), 403);
        let ok = c.get(format!("{base}/?t={token}")).send().await.unwrap();
        assert_eq!(ok.status(), 200);
        assert_eq!(ok.headers()["cache-control"], "no-store");
        assert_eq!(ok.headers()["referrer-policy"], "no-referrer");
        assert!(ok.text().await.unwrap().contains("EventSource"));
    }

    #[tokio::test]
    async fn a_question_from_the_page_needs_the_token_and_reaches_the_core_cleaned() {
        let hub = Hub::new(3);
        let token = new_token();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let addr = serve("127.0.0.1:0".parse().unwrap(), hub, token.clone(), None, Some(tx))
            .await
            .unwrap()
            .addr;
        let c = reqwest::Client::new();
        let ask =
            |t: &str, body: String| c.post(format!("http://{addr}/ask?t={t}")).body(body).send();
        assert_eq!(ask("", "q".into()).await.unwrap().status(), 403);
        assert_eq!(ask("wrong", "q".into()).await.unwrap().status(), 403);
        let get = c.get(format!("http://{addr}/ask?t={token}")).send().await.unwrap();
        assert!(get.status().is_client_error(), "only POST asks: {}", get.status());
        assert_eq!(ask(&token, " \n ".into()).await.unwrap().status(), 400);
        assert_eq!(ask(&token, "x".repeat(20_000)).await.unwrap().status(), 413);
        assert!(rx.try_recv().is_err(), "nothing refused got through");
        let ok = ask(&token, "Что такое\nCAP?".into()).await.unwrap();
        assert_eq!(ok.status(), 204);
        assert_eq!(ok.headers()["cache-control"], "no-store");
        assert_eq!(rx.recv().await, Some(Command::PageQuestion("Что такое CAP?".into())));
        let again = ask(&token, "И ещё?".into()).await.unwrap();
        assert_eq!(again.status(), 429, "one question every few seconds");

        let (addr, _hub, token) = start().await;
        let read_only =
            c.post(format!("http://{addr}/ask?t={token}")).body("q").send().await.unwrap();
        assert_eq!(read_only.status(), 403, "a server without the core's channel only reads");
    }

    #[tokio::test]
    async fn events_start_with_a_snapshot_then_stream_updates() {
        let (addr, hub, token) = start().await;
        hub.subtitle(crate::hub::Subtitle {
            id: 1,
            who: None,
            text: "earlier".into(),
            draft: false,
            voice: None,
        });
        let resp = reqwest::get(format!("http://{addr}/events?t={token}")).await.unwrap();
        assert_eq!(resp.status(), 200);
        let mut body = resp.bytes_stream();
        let mut parser = crate::llm::sse::SseParser::new();
        let mut events = Vec::new();
        let hub2 = hub.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            hub2.answer_start(Some("claude"));
            hub2.answer_delta("Hi");
        });
        while events.len() < 3 {
            let chunk = tokio::time::timeout(Duration::from_secs(5), body.next())
                .await
                .expect("event in time")
                .unwrap()
                .unwrap();
            events.extend(parser.push(&chunk).unwrap());
        }
        let first: serde_json::Value = serde_json::from_str(&events[0].data).unwrap();
        assert_eq!(first["type"], "snapshot");
        assert_eq!(first["state"]["subtitles"][0]["text"], "earlier");
        let third: serde_json::Value = serde_json::from_str(&events[2].data).unwrap();
        assert_eq!(third["type"], "answer_delta");
        assert_eq!(third["text"], "Hi");
    }
}
