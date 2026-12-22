use std::io::IsTerminal;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::Context;
use tokio::sync::{mpsc, oneshot};

use crate::control::Command;
use crate::hub::Hub;
use crate::overlay::{self, Overlay, UiEvent};
use crate::settings::Settings;

pub use lma_core::app::{Budget, Options, ShellEvent, local_model};
use lma_core::page::Page;

fn ui_event(e: ShellEvent) -> Option<UiEvent> {
    Some(match e {
        ShellEvent::ShotHide => UiEvent::ShotHide,
        ShellEvent::ShotShow => UiEvent::ShotShow,
        ShellEvent::Toggle => UiEvent::Toggle,
        ShellEvent::Focus => UiEvent::Focus,
        ShellEvent::Zoom(z) => UiEvent::Zoom(z),
        ShellEvent::Opacity(o) => UiEvent::Opacity(o),
        ShellEvent::ResetView => UiEvent::ResetView,
        ShellEvent::OpenSettings => UiEvent::OpenSettings,
        ShellEvent::OpenSetup => UiEvent::OpenSetup,
        ShellEvent::OpenQuestion => UiEvent::OpenQuestion,
        ShellEvent::Quit => UiEvent::Quit,
        ShellEvent::MoveOverlay(..)
        | ShellEvent::ResizeOverlay(_)
        | ShellEvent::NextMonitor
        | ShellEvent::ReadMode
        | ShellEvent::Serving
        | ShellEvent::StealthProbe(_) => {
            return None;
        }
    })
}

pub fn run(opts: Options) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .thread_name("lma-rt")
        .build()?;
    let hub = Hub::new(opts.config.overlay.subtitle_lines.max(8));
    let (done_tx, done_rx) = oneshot::channel::<anyhow::Result<()>>();
    let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(16);
    let (settings_tx, settings_rx) = mpsc::channel::<Settings>(4);

    let mut page = opts.page.subscribe();
    if std::io::stderr().is_terminal() {
        rt.spawn(async move {
            while page.changed().await.is_ok() {
                if let Page::On { url, fingerprint } = &*page.borrow_and_update() {
                    eprintln!("LMA page for a phone or tablet on this network:\n  {url}");
                    if let Some(sha) = fingerprint {
                        eprintln!(
                            "  accept the certificate once on the phone; its SHA-256 is\n  {sha}"
                        );
                    }
                }
            }
        });
    }

    let overlay_on = opts.overlay && opts.config.overlay.enabled;
    let overlay_cfg = opts.config.overlay.clone();
    let base_cfg = opts.base.clone();
    let settings_path = Settings::path(&opts.config_path);
    if overlay_on {
        let el = overlay::event_loop()?;
        let proxy = el.create_proxy();
        let notify = Mutex::new(proxy.clone());
        hub.set_notify(move |s| {
            let _ =
                notify.lock().expect("proxy lock").send_event(UiEvent::State(Box::new(s.clone())));
        });

        let (shell_tx, mut shell_rx) = mpsc::unbounded_channel::<ShellEvent>();
        let shell_proxy = proxy.clone();
        rt.spawn(async move {
            while let Some(e) = shell_rx.recv().await {
                if let Some(ui) = ui_event(e) {
                    let _ = shell_proxy.send_event(ui);
                }
            }
        });
        let core_proxy = proxy.clone();
        let ui_cmds = cmd_tx.clone();
        rt.spawn(async move {
            let result =
                lma_core::app::core(opts, hub, Some(shell_tx), (cmd_tx, cmd_rx), settings_rx).await;
            let _ = core_proxy.send_event(UiEvent::Quit);
            let _ = done_tx.send(result);
        });
        let link = overlay::SettingsLink { base: base_cfg, path: settings_path, tx: settings_tx };
        let mut ui = Overlay::new(overlay_cfg, ui_cmds, link);
        el.run_app(&mut ui).context("overlay event loop")?;
        let result =
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(3), done_rx).await });
        rt.shutdown_timeout(Duration::from_secs(3));
        match result {
            Ok(Ok(r)) => r,
            _ => Ok(()),
        }
    } else {
        rt.spawn(async move {
            drop(settings_tx);
            let result = lma_core::app::core(opts, hub, None, (cmd_tx, cmd_rx), settings_rx).await;
            let _ = done_tx.send(result);
        });
        let result = rt.block_on(done_rx).unwrap_or(Ok(()));
        rt.shutdown_timeout(Duration::from_secs(3));
        result
    }
}
