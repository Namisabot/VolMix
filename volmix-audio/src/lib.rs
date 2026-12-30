//! VolMix Audio-Kern: Lautstärke und Mute pro App über Core Audio Process Taps
//! (macOS 14.2+).
//!
//! Ablauf pro App, deren Lautstärke nicht 100 % ist oder die stumm ist:
//! 1. Process Tap auf alle Audio-Prozesse der App (inkl. Helper), mit
//!    `MutedWhenTapped`, damit der Originalton nicht mehr direkt ausgegeben wird.
//! 2. Private Aggregate Device aus dem aktuellen Ausgabegerät + diesem Tap.
//! 3. IOProc liest den Tap, multipliziert mit der Lautstärke (mit Rampe) und
//!    schreibt das Ergebnis auf das Ausgabegerät.
//!
//! Apps auf 100 %, nicht stumm, auf der Systemausgabe und ohne Plugins laufen ohne Tap,
//! also ohne zusätzliche Latenz. Plugins (Audio Units, VST3, CLAP) laufen im IOProc
//! zwischen Tap und Lautstärke.
//!
//! Die Entscheidungen (welche Apps erscheinen, wann umgeleitet wird, Tonberechnung,
//! Speichern) trifft `volmix-core`. Dieser Teil verbindet sie mit macOS.

#![cfg(target_os = "macos")]

mod backend;
mod ca;
mod check;
mod clap;
mod host;
mod icon;
mod listen;
pub mod instance;
mod mixer;
mod plugin;
mod procs;
pub mod scan;
pub mod system;
mod tap;
mod vst3;
pub mod watch;

pub use check::{check_child_main, check_file_plugins};
pub use mixer::Mixer;
pub use plugin::{PluginCheck, check_plugins};
pub use system::{OutputDevice, OutputState};
pub use volmix_core::mixer::{AppInfo, HiddenApp, PluginList};
