use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use crate::config::WebConfig;
use crate::control::Command;
use crate::hub::Hub;
use crate::web;

const RECHECK: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Page {
    #[default]
    Off,
    On {
        url: String,
        fingerprint: Option<String>,
    },
    Offline,
    Failed {
        error: String,
    },
}

impl Page {
    pub fn url(&self) -> Option<&str> {
        match self {
            Self::On { url, .. } => Some(url),
            _ => None,
        }
    }
}

struct Live {
    served: web::Served,
    ip: IpAddr,
    cfg: WebConfig,
}

pub async fn run(
    mut wish: watch::Receiver<WebConfig>,
    page: watch::Sender<Page>,
    hub: Hub,
    commands: mpsc::Sender<Command>,
    tls_dir: PathBuf,
) {
    let mut token = web::new_token();
    let mut live: Option<Live> = None;
    let mut bind = wish.borrow().bind.clone();
    loop {
        let cfg = wish.borrow_and_update().clone();
        let ip = if cfg.enabled { web::resolve_bind(&cfg.bind) } else { Ok(None) };
        let same = matches!((&live, &ip), (Some(l), Ok(Some(ip))) if l.ip == *ip && l.cfg == cfg);
        if !same {
            if let Some(old) = live.take() {
                old.served.stop().await;
            }
            if !cfg.enabled || cfg.bind != bind {
                token = web::new_token();
                bind.clone_from(&cfg.bind);
            }
            let now = match ip {
                Ok(None) if !cfg.enabled => Page::Off,
                Ok(None) => Page::Offline,
                Ok(Some(ip)) => match open(&cfg, ip, &hub, &token, &commands, &tls_dir).await {
                    Ok((served, now)) => {
                        live = Some(Live { served, ip, cfg: cfg.clone() });
                        now
                    }
                    Err(e) => Page::Failed { error: format!("{e:#}") },
                },
                Err(e) => Page::Failed { error: format!("{e:#}") },
            };
            page.send_if_modified(|old| {
                let new = *old != now;
                if new {
                    match &now {
                        Page::Failed { error } => tracing::warn!("phone page: {error}"),
                        Page::Offline => tracing::warn!("phone page: no LAN address"),
                        Page::On { .. } => tracing::info!("phone page: on"),
                        Page::Off => tracing::info!("phone page: off"),
                    }
                    *old = now;
                }
                new
            });
        }
        let gone = if cfg.enabled {
            matches!(tokio::time::timeout(RECHECK, wish.changed()).await, Ok(Err(_)))
        } else {
            wish.changed().await.is_err()
        };
        if gone {
            if let Some(old) = live.take() {
                old.served.stop().await;
            }
            return;
        }
    }
}

async fn open(
    cfg: &WebConfig,
    ip: IpAddr,
    hub: &Hub,
    token: &str,
    commands: &mpsc::Sender<Command>,
    tls_dir: &std::path::Path,
) -> anyhow::Result<(web::Served, Page)> {
    let tls = cfg.tls.then(|| web::load_or_create_tls(tls_dir, ip)).transpose()?;
    let served = web::serve(
        (ip, cfg.port).into(),
        hub.clone(),
        token.to_owned(),
        tls.as_ref(),
        Some(commands.clone()),
    )
    .await?;
    let scheme = if tls.is_some() { "https" } else { "http" };
    let url = format!("{scheme}://{}/?t={token}", served.addr);
    Ok((served, Page::On { url, fingerprint: tls.map(|t| t.fingerprint) }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    struct Rig {
        wish: watch::Sender<WebConfig>,
        page: watch::Receiver<Page>,
        task: tokio::task::JoinHandle<()>,
        dir: PathBuf,
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn cfg(enabled: bool, port: u16) -> WebConfig {
        WebConfig { enabled, bind: "127.0.0.1".into(), port, tls: false }
    }

    fn rig(name: &str, first: WebConfig) -> Rig {
        let dir = std::env::temp_dir().join(format!("lma-page-{}-{name}", std::process::id()));
        let (wish, wish_rx) = watch::channel(first);
        let (page_tx, page) = watch::channel(Page::Off);
        let (tx, _rx) = mpsc::channel(4);
        let task = tokio::spawn(run(wish_rx, page_tx, Hub::new(3), tx, dir.clone()));
        Rig { wish, page, task, dir }
    }

    impl Rig {
        async fn until(&mut self, what: impl Fn(&Page) -> bool) -> Page {
            tokio::time::timeout(Duration::from_secs(8), self.page.wait_for(what))
                .await
                .expect("the page changed in time")
                .unwrap()
                .clone()
        }
    }

    #[tokio::test]
    async fn switching_it_off_closes_open_pages_and_kills_the_old_link() {
        let port = free_port();
        let mut r = rig("off", cfg(false, port));
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "off at start");

        r.wish.send(cfg(true, port)).unwrap();
        let first = r.until(|p| p.url().is_some()).await.url().unwrap().to_owned();
        assert_eq!(reqwest::get(&first).await.unwrap().status(), 200);
        let events = first.replace("/?t=", "/events?t=");
        let mut open = reqwest::get(&events).await.unwrap().bytes_stream();
        assert!(open.next().await.unwrap().is_ok(), "the snapshot arrives");

        r.wish.send(cfg(false, port)).unwrap();
        r.until(|p| *p == Page::Off).await;
        let end = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(Ok(_)) = open.next().await {}
        });
        assert!(end.await.is_ok(), "an open page stops getting the meeting");
        assert!(reqwest::get(&first).await.is_err());

        r.wish.send(cfg(true, port)).unwrap();
        let second = r.until(|p| p.url().is_some()).await.url().unwrap().to_owned();
        assert_ne!(first, second, "a new link each time");
        assert_eq!(reqwest::get(&first).await.unwrap().status(), 403);
        assert_eq!(reqwest::get(&second).await.unwrap().status(), 200);
    }

    #[tokio::test]
    async fn a_busy_port_is_reported_and_taken_once_it_is_free() {
        let port = free_port();
        let holder = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        let mut r = rig("busy", cfg(true, port));
        r.until(|p| matches!(p, Page::Failed { .. })).await;
        drop(holder);
        r.until(|p| p.url().is_some()).await;
    }

    #[tokio::test]
    async fn an_unrelated_wish_keeps_the_link_and_a_new_port_moves_it() {
        let (a, b) = (free_port(), free_port());
        let mut r = rig("same", cfg(true, a));
        let first = r.until(|p| p.url().is_some()).await;
        r.wish.send(cfg(true, a)).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(*r.page.borrow(), first);
        r.wish.send(cfg(true, b)).unwrap();
        let moved = r.until(|p| *p != first).await;
        assert!(moved.url().unwrap().contains(&format!(":{b}/")));
        assert!(reqwest::get(first.url().unwrap()).await.is_err());
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn another_address_to_listen_on_makes_the_old_link_useless() {
        let port = free_port();
        let mut r = rig("bind", cfg(true, port));
        let token = |p: &Page| p.url().unwrap().split_once("?t=").unwrap().1.to_owned();
        let first = r.until(|p| p.url().is_some()).await;
        r.wish.send(WebConfig { bind: "127.0.0.2".into(), ..cfg(true, port) }).unwrap();
        let moved = r.until(|p| *p != first).await;
        assert_ne!(token(&first), token(&moved));
        assert_eq!(reqwest::get(moved.url().unwrap()).await.unwrap().status(), 200);
    }

    #[tokio::test]
    async fn it_stops_with_the_app_and_https_reports_the_fingerprint() {
        let port = free_port();
        let mut r = rig("tls", WebConfig { tls: true, ..cfg(true, port) });
        let Page::On { url, fingerprint } = r.until(|p| p.url().is_some()).await else { panic!() };
        assert!(url.starts_with("https://127.0.0.1:"));
        assert_eq!(fingerprint.unwrap().len(), 32 * 3 - 1);
        drop(r.wish);
        tokio::time::timeout(Duration::from_secs(3), r.task).await.unwrap().unwrap();
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err());
        let _ = std::fs::remove_dir_all(&r.dir);
    }
}
