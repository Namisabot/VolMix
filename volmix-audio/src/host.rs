//! Gemeinsames für Plugins aus Bundle-Dateien (VST3, CLAP): Bundles laden, Arbeit im
//! Haupt-Thread erledigen, Fenster für die Oberfläche eines Plugins.

use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowDidResizeNotification,
    NSWindowStyleMask, NSWindowWillCloseNotification,
};
use objc2_core_foundation::{
    CFBundle, CFError, CFNumber, CFRetained, CFString, CFURL, kCFBundleExecutableArchitectureARM64,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

/// So lange wird höchstens auf den Haupt-Thread gewartet.
pub const MAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Ein Wert, der in den Haupt-Thread (oder zurück) gereicht wird, obwohl Rust das nicht
/// erlaubt (Zeiger auf Plugins). Benutzt wird er nur in einem Thread zur Zeit.
pub struct Pass<T>(pub T);
unsafe impl<T> Send for Pass<T> {}

/// `f` im Haupt-Thread ausführen und auf das Ergebnis warten (höchstens `max`). Läuft der
/// Aufrufer schon im Haupt-Thread, direkt. `None`: Der Haupt-Thread kam nicht dazu.
pub fn on_main<T: 'static>(max: Duration, f: impl FnOnce() -> T + 'static) -> Option<T> {
    if MainThreadMarker::new().is_some() {
        return Some(f());
    }
    let (tx, rx) = mpsc::sync_channel::<Pass<T>>(1);
    let job = Pass(f);
    DispatchQueue::main().exec_async(move || {
        let job = job;
        let _ = tx.send(Pass((job.0)()));
    });
    rx.recv_timeout(max).ok().map(|p| p.0)
}

/// `f` später im Haupt-Thread ausführen (ohne zu warten).
pub fn later_on_main(f: impl FnOnce() + 'static) {
    let job = Pass(f);
    DispatchQueue::main().exec_async(move || {
        let job = job;
        (job.0)()
    });
}

/// Läuft der Aufrufer im Haupt-Thread?
pub fn is_main_thread() -> bool {
    MainThreadMarker::new().is_some()
}

// ---------- Bundles ----------

/// Ein geladenes Plugin-Bundle. Es bleibt geladen, solange VolMix läuft: Plugin-Code
/// wieder auszuladen ist unsicher.
pub struct Bundle {
    cf: CFRetained<CFBundle>,
    pub path: PathBuf,
}

unsafe impl Send for Bundle {}
unsafe impl Sync for Bundle {}

static BUNDLES: LazyLock<Mutex<HashMap<PathBuf, Arc<Bundle>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn cf_error(err: *mut CFError) -> String {
    if err.is_null() {
        return "unknown error".into();
    }
    let err = unsafe { CFRetained::from_raw(NonNull::new_unchecked(err)) };
    err.description()
        .map(|d| d.to_string())
        .unwrap_or_else(|| "unknown error".into())
}

/// Bundle laden (einmal pro Pfad). Nur Bundles mit Code für Apple Silicon.
pub fn open_bundle(path: &Path) -> Result<Arc<Bundle>, String> {
    let mut map = BUNDLES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(b) = map.get(path) {
        return Ok(b.clone());
    }
    let url = CFURL::from_directory_path(path).ok_or("invalid path")?;
    let cf = CFBundle::new(None, Some(&url)).ok_or("not a bundle")?;
    if let Some(archs) = cf.executable_architectures() {
        let archs = unsafe { archs.cast_unchecked::<CFNumber>() };
        let arm = archs
            .iter()
            .any(|n| n.as_i32() == Some(kCFBundleExecutableArchitectureARM64 as i32));
        if !archs.is_empty() && !arm {
            return Err("Intel only (no code for Apple Silicon)".into());
        }
    }
    let mut err: *mut CFError = ptr::null_mut();
    if !unsafe { cf.load_executable_and_return_error(&mut err) } {
        return Err(format!("cannot load: {}", cf_error(err)));
    }
    let b = Arc::new(Bundle {
        cf,
        path: path.to_path_buf(),
    });
    map.insert(path.to_path_buf(), b.clone());
    Ok(b)
}

impl Bundle {
    /// Adresse einer Funktion im Bundle (null, wenn es sie nicht gibt).
    pub fn function(&self, name: &str) -> *mut c_void {
        self.cf
            .function_pointer_for_name(Some(&CFString::from_str(name)))
    }

    /// Adresse einer Variable im Bundle (null, wenn es sie nicht gibt).
    pub fn data(&self, name: &str) -> *mut c_void {
        self.cf
            .data_pointer_for_name(Some(&CFString::from_str(name)))
    }

    /// Der CFBundleRef (für VST3s `bundleEntry`).
    pub fn cf_ref(&self) -> *mut c_void {
        let r: &CFBundle = &self.cf;
        r as *const CFBundle as *mut c_void
    }

    pub fn path_cstring(&self) -> CString {
        CString::new(self.path.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

// ---------- Fenster ----------

type Observer = Retained<ProtocolObject<dyn NSObjectProtocol>>;

/// Ein Fenster für die Oberfläche eines Plugins (nur im Haupt-Thread). Die Oberfläche
/// hängt sich in [`EditorWindow::view`] ein.
pub struct EditorWindow {
    pub window: Retained<NSWindow>,
    pub view: Retained<NSView>,
    observers: Vec<Observer>,
}

impl EditorWindow {
    /// Neues Fenster (noch nicht sichtbar) mit einer Fläche von `w`×`h` Punkten.
    /// `on_close` kommt, wenn der Nutzer es schließt; `on_resize` mit der neuen Größe,
    /// wenn er es größer oder kleiner zieht.
    pub fn new(
        mtm: MainThreadMarker,
        title: &str,
        size: (f64, f64),
        resizable: bool,
        on_close: impl Fn() + 'static,
        on_resize: impl Fn(f64, f64) + 'static,
    ) -> Self {
        let (w, h) = (size.0.max(80.0), size.1.max(60.0));
        let mut style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable;
        if resizable {
            style |= NSWindowStyleMask::Resizable;
        }
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let view = NSView::initWithFrame(NSView::alloc(mtm), rect);
        window.setContentView(Some(&view));
        window.setTitle(&NSString::from_str(title));
        window.center();
        let center = NSNotificationCenter::defaultCenter();
        let close = RcBlock::new(move |_: NonNull<NSNotification>| on_close());
        let resized_view = view.clone();
        let resize = RcBlock::new(move |_: NonNull<NSNotification>| {
            let s = resized_view.frame().size;
            on_resize(s.width, s.height);
        });
        let obj: &objc2::runtime::AnyObject = &window;
        let observers = unsafe {
            vec![
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowWillCloseNotification),
                    Some(obj),
                    None,
                    &close,
                ),
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowDidResizeNotification),
                    Some(obj),
                    None,
                    &resize,
                ),
            ]
        };
        Self {
            window,
            view,
            observers,
        }
    }

    /// Nach vorn holen und VolMix aktivieren.
    pub fn show(&self, mtm: MainThreadMarker) {
        self.window.makeKeyAndOrderFront(None);
        NSApplication::sharedApplication(mtm).activate();
    }

    pub fn set_title(&self, title: &str) {
        self.window.setTitle(&NSString::from_str(title));
    }

    /// Fläche auf `w`×`h` Punkte bringen (die Oberfläche des Plugins will es so).
    pub fn set_content_size(&self, w: f64, h: f64) {
        if w >= 1.0 && h >= 1.0 {
            self.window.setContentSize(NSSize::new(w, h));
        }
    }

    pub fn content_size(&self) -> (f64, f64) {
        let s = self.view.frame().size;
        (s.width, s.height)
    }

    pub fn view_ptr(&self) -> *mut c_void {
        let v: &NSView = &self.view;
        v as *const NSView as *mut c_void
    }

    /// Fenster schließen, ohne dass `on_close` kommt.
    pub fn close(mut self) {
        self.unobserve();
        self.window.close();
    }

    fn unobserve(&mut self) {
        let center = NSNotificationCenter::defaultCenter();
        for o in self.observers.drain(..) {
            let o: &objc2::runtime::AnyObject = o.as_ref();
            unsafe { center.removeObserver(o) };
        }
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        self.unobserve();
    }
}
