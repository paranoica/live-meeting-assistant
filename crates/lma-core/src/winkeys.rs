use std::collections::BTreeMap;

use crate::shortcuts::{Shortcut, Wish};

pub(crate) const HOTKEYS_PARTLY: &str =
    "Часть хоткеев не привязана: их держит другая программа или их нельзя разобрать";

pub(crate) fn plan(wish: &Wish) -> Vec<(Shortcut, (u32, u32))> {
    if wish.suspended {
        return Vec::new();
    }
    wish.shortcuts
        .iter()
        .filter_map(|s| {
            lma_platform::hotkeys::parse_gtk_accel(&s.trigger).map(|key| (s.clone(), key))
        })
        .collect()
}

pub(crate) fn outcome(
    wish: &Wish,
    planned: &[(Shortcut, (u32, u32))],
    ok: &[bool],
) -> (BTreeMap<String, String>, Option<&'static str>) {
    let labels: BTreeMap<String, String> = planned
        .iter()
        .zip(ok)
        .filter(|(_, bound)| **bound)
        .map(|((s, _), _)| (s.id.to_owned(), crate::i18n::accel_label(&s.trigger)))
        .collect();
    let wanted = wish.shortcuts.iter().filter(|s| !s.trigger.trim().is_empty()).count();
    let note = (!wish.suspended && labels.len() < wanted).then_some(HOTKEYS_PARTLY);
    (labels, note)
}

#[cfg(windows)]
pub(crate) async fn run(
    mut wish: tokio::sync::watch::Receiver<Wish>,
    tx: tokio::sync::mpsc::Sender<crate::control::Command>,
    hub: crate::hub::Hub,
) -> anyhow::Result<()> {
    use std::sync::{Arc, Mutex};
    let commands: Arc<Mutex<Vec<crate::control::Command>>> = Arc::default();
    let hits = commands.clone();
    let keys = lma_platform::hotkeys::HotkeyThread::spawn(move |i| {
        if let Some(cmd) = hits.lock().expect("hotkeys lock").get(i).cloned() {
            let _ = tx.try_send(cmd);
        }
    })?;
    loop {
        let w = wish.borrow_and_update().clone();
        let planned = plan(&w);
        *commands.lock().expect("hotkeys lock") =
            planned.iter().map(|(s, _)| s.command.clone()).collect();
        let ok = keys.set(planned.iter().map(|(_, k)| *k).collect());
        if !w.suspended {
            let (labels, note) = outcome(&w, &planned, &ok);
            hub.set_hotkeys(labels);
            hub.hotkeys_note(note);
        }
        if wish.changed().await.is_err() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Command;

    fn sc(id: &'static str, trigger: &str, command: Command) -> Shortcut {
        Shortcut { id, description: "", trigger: trigger.into(), command }
    }

    fn wish(suspended: bool) -> Wish {
        Wish {
            shortcuts: vec![
                sc("ask", "<Control><Alt>space", Command::Ask),
                sc("clear_shots", "", Command::ClearShots),
                sc("solve", "<Control><Alt>s", Command::Solve),
                sc("odd", "<Hyper>q", Command::Toggle),
                sc("record", "<Control><Alt>o", Command::Record),
            ],
            suspended,
        }
    }

    #[test]
    fn the_plan_keeps_order_and_skips_empty_and_unreadable_triggers() {
        let p = plan(&wish(false));
        let ids: Vec<_> = p.iter().map(|(s, _)| s.id).collect();
        assert_eq!(ids, ["ask", "solve", "record"]);
        assert_eq!(p[0].1, (0x3, 0x20));
        assert_eq!(p[1].0.command, Command::Solve);
        assert_eq!(p[2].1, (0x3, 0x4F));
    }

    #[test]
    fn a_suspended_wish_holds_no_keys() {
        assert!(plan(&wish(true)).is_empty());
        assert!(plan(&Wish::default()).is_empty());
    }

    #[test]
    fn labels_show_only_bound_keys_and_a_note_tells_what_is_missing() {
        let w = wish(false);
        let p = plan(&w);
        let (labels, note) = outcome(&w, &p, &[true, false, true]);
        assert_eq!(
            labels,
            BTreeMap::from([
                ("ask".to_owned(), "Ctrl+Alt+Space".to_owned()),
                ("record".to_owned(), "Ctrl+Alt+O".to_owned()),
            ])
        );
        assert_eq!(note, Some(HOTKEYS_PARTLY), "solve is held elsewhere and odd is unreadable");

        let clean = Wish { shortcuts: w.shortcuts[..3].to_vec(), suspended: false };
        let p = plan(&clean);
        let (labels, note) = outcome(&clean, &p, &[true, true]);
        assert_eq!(labels.len(), 2);
        assert_eq!(note, None, "an empty trigger is not a failure");

        let (labels, note) = outcome(&Wish::default(), &[], &[]);
        assert!(labels.is_empty());
        assert_eq!(note, None);
    }
}
