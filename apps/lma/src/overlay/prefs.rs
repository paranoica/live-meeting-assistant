//! What the user changed on the overlay itself, kept across runs in
//! `~/.local/state/lma/overlay.toml`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::i18n::Lang;

pub const ZOOM_MIN: f32 = 0.6;
pub const ZOOM_MAX: f32 = 2.0;
pub const OPACITY_MIN: f32 = 0.2;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Top-left corner on the screen; `None` until the panel is dragged.
    pub pos: Option<(i32, i32)>,
    pub zoom: Option<f32>,
    pub opacity: Option<f32>,
    pub lang: Option<Lang>,
    /// Answer card size at zoom 1 after a resize from its corner, logical pixels.
    pub card: Option<(u32, u32)>,
}

impl Prefs {
    pub fn path() -> Option<PathBuf> {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
            .map(|base| base.join("lma").join("overlay.toml"))
    }

    /// A missing or unreadable file gives the defaults; out-of-range values are clamped.
    pub fn load(path: &Path) -> Self {
        let mut p: Self = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default();
        p.zoom = p.zoom.filter(|z| z.is_finite()).map(|z| z.clamp(ZOOM_MIN, ZOOM_MAX));
        p.opacity = p.opacity.filter(|o| o.is_finite()).map(|o| o.clamp(OPACITY_MIN, 1.0));
        let (lo, hi) = (crate::config::CARD_MIN, crate::config::CARD_MAX);
        p.card = p.card.map(|(w, h)| (w.clamp(lo.0, hi), h.clamp(lo.1, hi)));
        p
    }

    /// Written to a temporary file and renamed, so a crash never leaves half a file.
    ///
    /// # Errors
    /// When the directory or the file cannot be written.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if *self == Self::default() {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => return Ok(()),
            }
        }
        let dir = path.parent().ok_or_else(|| anyhow::anyhow!("prefs path has no parent"))?;
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("lma-prefs-{}-{name}", std::process::id()))
            .join("overlay.toml")
    }

    #[test]
    fn round_trip() {
        let path = tmp("rt");
        let p = Prefs {
            pos: Some((-20, 40)),
            zoom: Some(1.3),
            opacity: Some(0.5),
            lang: Some(Lang::Ru),
            card: Some((700, 300)),
        };
        p.save(&path).unwrap();
        assert_eq!(Prefs::load(&path), p);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn missing_or_broken_file_gives_defaults() {
        assert_eq!(Prefs::load(Path::new("/nonexistent/lma/overlay.toml")), Prefs::default());
        let path = tmp("bad");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "zoom = \"big\"").unwrap();
        assert_eq!(Prefs::load(&path), Prefs::default());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn out_of_range_values_are_clamped_and_nan_dropped() {
        let path = tmp("clamp");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "zoom = 9.0\nopacity = 0.0\ncard = [10, 99999]\n").unwrap();
        let p = Prefs::load(&path);
        assert_eq!((p.zoom, p.opacity), (Some(ZOOM_MAX), Some(OPACITY_MIN)));
        assert_eq!(p.card, Some((crate::config::CARD_MIN.0, crate::config::CARD_MAX)));
        std::fs::write(&path, "zoom = nan\nopacity = 0.7\n").unwrap();
        let p = Prefs::load(&path);
        assert_eq!((p.zoom, p.opacity), (None, Some(0.7)));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn saving_the_defaults_removes_the_file() {
        let path = tmp("reset");
        Prefs { zoom: Some(1.5), ..Prefs::default() }.save(&path).unwrap();
        assert!(path.exists());
        Prefs::default().save(&path).unwrap();
        assert!(!path.exists());
        Prefs::default().save(&path).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
