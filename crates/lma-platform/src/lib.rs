pub mod audio_in;
pub mod capture;
#[cfg(target_os = "macos")]
pub mod clicks_mac;
#[cfg(windows)]
pub mod clickthrough;
pub mod hotkeys;
#[cfg(target_os = "macos")]
pub mod menu_mac;
pub mod net;
pub mod paths;
#[cfg(windows)]
pub mod pipe;
pub mod process;
#[cfg(any(target_os = "macos", test))]
mod resample;
pub mod screen;
pub mod secrets;
pub mod shape;
