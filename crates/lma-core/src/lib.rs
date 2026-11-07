//! LMA core: the platform-agnostic backend — speech recognition, the audio pipeline, LLM
//! providers, sessions, settings, the control socket and the LAN page. No UI, no windowing.

pub mod app;
pub mod audio;
pub mod bench;
pub mod config;
pub mod context;
pub mod control;
pub mod hub;
pub mod i18n;
pub mod llm;
pub mod local;
pub mod md;
pub mod portal;
pub mod presets;
pub mod session;
pub mod settings;
pub mod setup;
pub mod stt;
pub mod transcript;
pub mod voices;
pub mod web;
pub mod wer;

// Keys live in the platform crate; let core modules keep using `crate::keys`.
pub(crate) use lma_platform::secrets as keys;
