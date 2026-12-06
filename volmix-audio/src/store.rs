//! Gespeicherte Lautstärken pro App (JSON unter ~/Library/Application Support/VolMix).

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Setting {
    /// 0.0 ... 1.0 (Reglerstellung)
    pub volume: f32,
    pub muted: bool,
}

impl Default for Setting {
    fn default() -> Self {
        Self { volume: 1.0, muted: false }
    }
}

impl Setting {
    /// Ist die App unverändert (dann brauchen wir keinen Tap)?
    pub fn is_neutral(&self) -> bool {
        !self.muted && self.volume >= 0.999
    }
    /// Reglerstellung -> Verstärkung. Quadratische Kurve, damit sich der Regler
    /// gleichmäßiger anfühlt (unser Gehör ist logarithmisch).
    pub fn gain(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume.clamp(0.0, 1.0).powi(2) }
    }
}

#[derive(Default)]
pub struct Store {
    pub settings: HashMap<String, Setting>,
    path: Option<PathBuf>,
    /// Ungespeicherte Änderungen (gespeichert wird gebündelt, nicht bei jeder Reglerbewegung).
    dirty: bool,
}

impl Store {
    pub fn load() -> Self {
        let path = dirs::data_dir().map(|d| d.join("VolMix").join("volumes.json"));
        let settings = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { settings, path, dirty: false }
    }

    pub fn get(&self, key: &str) -> Setting {
        self.settings.get(key).copied().unwrap_or_default()
    }

    pub fn set(&mut self, key: &str, s: Setting) {
        if s.is_neutral() {
            self.settings.remove(key);
        } else {
            self.settings.insert(key.to_string(), s);
        }
        self.dirty = true;
    }

    /// Speichert, falls sich seit dem letzten Mal etwas geändert hat.
    pub fn flush(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let Some(p) = &self.path else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(&self.settings) {
            let _ = std::fs::write(p, json);
        }
    }
}
