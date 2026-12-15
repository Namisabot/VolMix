//! Die echte macOS-Umgebung für den Mixer aus volmix-core.

use std::sync::Arc;
use std::time::Instant;

use volmix_core::fx::{Loaded, PluginInfo, SharedChain, Slot};
use volmix_core::grouping::{AppMeta, ProcEnv, ProcInfo};
use volmix_core::mixer::{Backend, PluginScan, TapHandle};

use crate::tap::AppTap;
use crate::{ca, clap, icon, plugin, procs, scan, system, vst3};

#[derive(Default)]
pub struct CaBackend {
    /// Gefundene Audio Units (die Suche danach ist schnell und läuft direkt)
    au: Vec<PluginInfo>,
    /// So oft wurde gesucht
    scans: u64,
}

impl ProcEnv for CaBackend {
    fn responsible_pid(&self, pid: i32) -> i32 {
        procs::responsible_pid(pid)
    }

    fn app_meta(&self, pid: i32) -> Option<AppMeta> {
        icon::app_meta(pid)
    }

    fn parent_pid(&self, pid: i32) -> i32 {
        procs::parent_pid(pid)
    }
}

impl Backend for CaBackend {
    type Tap = AppTap;

    fn processes(&mut self) -> Vec<ProcInfo> {
        procs::list_processes()
    }

    fn regular_apps(&mut self) -> Vec<(Option<String>, i32)> {
        procs::regular_apps()
    }

    fn default_output_uid(&mut self) -> String {
        ca::default_output_device().and_then(ca::device_uid).unwrap_or_default()
    }

    fn output_uids(&mut self) -> Vec<String> {
        system::output_devices().into_iter().map(|d| d.uid).collect()
    }

    fn app_name(&mut self, pid: i32) -> Option<String> {
        icon::name_for_pid(pid)
    }

    fn app_icon(&mut self, pid: i32) -> Option<String> {
        icon::icon_data_url(pid)
    }

    fn system_icon(&mut self) -> Option<String> {
        icon::system_icon_data_url()
    }

    fn create_tap(&mut self, key: &str, objects: &[u32], gain: f32, output_uid: &str, chain: &Arc<SharedChain>) -> Result<AppTap, String> {
        AppTap::new(key, objects, gain, output_uid, chain.clone()).map_err(|e| e.to_string())
    }

    fn plugins(&mut self) -> Vec<PluginInfo> {
        let mut all = self.au.clone();
        all.extend(scan::known());
        all
    }

    fn scan_plugins(&mut self, folders: &[String]) {
        self.au = plugin::scan();
        // Beim Start nicht jedes Mal wieder versuchen, was sich schon nicht öffnen ließ.
        scan::start(folders, self.scans > 0);
        self.scans += 1;
    }

    fn plugin_scan(&self) -> PluginScan {
        let s = scan::state();
        PluginScan {
            version: s.version + self.scans,
            running: s.running,
        }
    }

    fn load_plugin(&mut self, slot: &Slot) -> Result<Loaded, String> {
        match slot.id.split(':').next() {
            Some("au") => plugin::load(slot),
            Some("clap") => clap::load(slot),
            Some("vst3") => vst3::load(slot),
            _ => Err(format!("{}: unknown plugin format", slot.id)),
        }
    }

    fn now(&self) -> Instant {
        Instant::now()
    }
}

impl TapHandle for AppTap {
    fn objects(&self) -> &[u32] {
        &self.objects
    }

    fn output_uid(&self) -> &str {
        &self.output_uid
    }

    fn set_gain(&self, gain: f32) {
        self.shared.set_gain(gain);
    }

    fn describe(&self) -> String {
        AppTap::describe(self)
    }

    fn silence(&self) -> Option<std::time::Duration> {
        Some(AppTap::silence(self))
    }
    fn heard(&self) -> Option<bool> {
        Some(AppTap::heard(self))
    }
}
