//! Platform-specific services for LMA, kept apart from the core logic so each OS can provide
//! its own backend. Linux first; Windows and macOS fill in later.

pub mod secrets;
