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
//! Apps auf 100 % und nicht stumm laufen ohne Tap, also ohne zusätzliche Latenz.

#![cfg(target_os = "macos")]

mod ca;
mod icon;
pub mod instance;
mod mixer;
mod procs;
mod store;
pub mod system;
mod tap;
pub mod watch;

pub use mixer::{AppInfo, Mixer};
pub use system::{OutputDevice, OutputState};
