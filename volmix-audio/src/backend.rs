//! Die echte macOS-Umgebung für den Mixer aus volmix-core.

use std::time::Instant;

use volmix_core::grouping::{AppMeta, ProcEnv, ProcInfo};
use volmix_core::mixer::{Backend, TapHandle};

use crate::tap::AppTap;
use crate::{ca, icon, procs};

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

    fn app_name(&mut self, pid: i32) -> Option<String> {
        icon::name_for_pid(pid)
    }

    fn app_icon(&mut self, pid: i32) -> Option<String> {
        icon::icon_data_url(pid)
    }

    fn system_icon(&mut self) -> Option<String> {
        icon::system_icon_data_url()
    }

    fn create_tap(&mut self, key: &str, objects: &[u32], gain: f32) -> Result<AppTap, String> {
        AppTap::new(key, objects, gain).map_err(|e| e.to_string())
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
}
