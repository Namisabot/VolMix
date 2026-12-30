//! Der Visualizer von VolMix: zeichnet MilkDrop-Presets mit der Engine Lactea
//! (<https://github.com/FionaPreroll/lactea>) hinter die Fenster auf den Desktop.
//!
//! Gezeichnet wird in einem eigenen Prozess (dieselbe Programmdatei mit `--volmix-visualizer`,
//! siehe [`helper`]): Stürzt ein Preset oder der Grafiktreiber ab, läuft der Ton weiter.
//! Die Listen der Presets, das Lesen der Sammlung und das Zeichnen folgen infrasonic
//! (<https://github.com/FionaPreroll/infrasonic>).

pub mod archive;
pub mod collections;
#[cfg(target_os = "macos")]
mod desktop;
pub mod helper;
pub mod order;
pub mod render;

#[cfg(test)]
mod testing;

// Die mitgelieferten Presets (`STARTER`), von build.rs aus assets/presets gebaut.
include!(concat!(env!("OUT_DIR"), "/starter.rs"));
