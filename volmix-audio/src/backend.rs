//! Die echte macOS-Umgebung für den Mixer aus volmix-core.

use std::sync::Arc;
use std::time::Instant;

use volmix_core::fx::{Loaded, PluginInfo, SharedChain, Slot};
use volmix_core::grouping::{AppMeta, ProcEnv, ProcInfo};
use volmix_core::mixer::{Backend, TapHandle};

use crate::tap::AppTap;
use crate::{ca, icon, plugin, procs, system};

pub struct CaBackend;

impl ProcEnv for CaBackend {
    fn responsible_pid(&self, pid: i32) -> i32 {
        procs::responsible_pid(pid)
    }

    fn app_meta(&self, pid: i32) -> Option<AppMeta> {
        icon::app_meta(pid)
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
        plugin::scan()
    }

    fn load_plugin(&mut self, slot: &Slot) -> Result<Loaded, String> {
        plugin::load(slot)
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
}
