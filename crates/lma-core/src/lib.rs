pub mod app;
pub mod audio;
pub mod bench;
pub mod config;
pub mod context;
pub mod desktop;
pub mod control;
pub mod diar;
pub mod gnome_keys;
pub mod hub;
pub mod i18n;
#[cfg(target_os = "linux")]
pub mod hypr;
#[cfg(target_os = "linux")]
pub mod kwin;
#[cfg(target_os = "linux")]
pub mod mutter;
pub mod llm;
pub mod local;
pub mod md;
#[cfg(target_os = "linux")]
pub mod portal;
#[cfg(not(target_os = "linux"))]
#[path = "portal_none.rs"]
pub mod portal;
pub mod presets;
pub mod rag;
pub mod session;
pub mod settings;
pub mod setup;
pub mod shortcuts;
pub mod stt;
pub mod transcript;
pub mod voices;
pub mod web;
pub mod wer;
#[cfg(any(windows, target_os = "macos", test))]
pub mod winkeys;

pub(crate) use lma_platform::secrets as keys;

pub fn save_key(var: String, key: Option<String>) {
    keys::Saver::default().save(var, key, || {});
}
