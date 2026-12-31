//! Hilfen für die Tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Ein leerer Ordner, der beim Verwerfen wieder verschwindet.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("volmix-vis-{}-{n}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("temp dir");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Führt einen Test, der Presets lädt, auf einem Thread mit dem Stack aus, den das Zeichnen
/// braucht ([`crate::render::RENDER_STACK`]). Die Threads der Tests haben nur 2 MiB; das
/// reicht ohne Optimierung nicht überall, und ein Überlauf beendet den ganzen Testlauf.
pub fn on_render_stack(test: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().name("render-test".into()).stack_size(crate::render::RENDER_STACK).spawn(test).expect("test thread");
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}
