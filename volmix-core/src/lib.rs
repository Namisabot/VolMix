//! VolMix-Kern: alles, was VolMix entscheidet und berechnet, ohne macOS-Anbindung.
//!
//! Dieser Teil läuft auf jedem System und wird deshalb auf Linux getestet
//! (Unit-Tests mit Abdeckungsmessung, Dauertests und Zufallstests). Die macOS-Teile
//! (`volmix-audio`, `src-tauri`) verbinden ihn nur noch mit Core Audio und AppKit.

pub mod abl;
pub mod child;
pub mod device;
pub mod dsp;
pub mod fx;
pub mod grouping;
pub mod i18n;
pub mod instance;
pub mod journal;
pub mod login;
pub mod mixer;
pub mod report;
pub mod setting;
pub mod update;
pub mod view;
pub mod vis;
pub mod visfeed;

#[cfg(any(test, feature = "testing"))]
pub mod fake;
