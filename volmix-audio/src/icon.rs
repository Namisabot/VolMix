//! App-Infos (Bundle-ID, Art der App) und Icons (als PNG-Data-URL) über AppKit.

use base64::Engine;
use objc2::AnyThread;
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext,
    NSImage, NSRunningApplication, NSWorkspace,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

/// Was wir über die App hinter einer PID wissen.
pub struct AppMeta {
    pub bundle_id: Option<String>,
    /// Normale App mit Dock-Symbol (keine Menüleisten-App, kein Hintergrunddienst).
    pub regular: bool,
}

/// `None`, wenn es zu der PID keine "App" gibt (z. B. bei Systemdiensten).
pub fn app_meta(pid: i32) -> Option<AppMeta> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    Some(AppMeta {
        bundle_id: app.bundleIdentifier().map(|s| s.to_string()),
        regular: app.activationPolicy() == NSApplicationActivationPolicy::Regular,
    })
}

pub fn name_for_pid(pid: i32) -> Option<String> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    app.localizedName().map(|s| s.to_string())
}

pub fn icon_data_url(pid: i32) -> Option<String> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    let icon = app.icon()?;
    render_png(&icon)
}

/// Symbol für den Eintrag "System": das Icon der Systemeinstellungen.
pub fn system_icon_data_url() -> Option<String> {
    let ws = NSWorkspace::sharedWorkspace();
    let icon = ws.iconForFile(&NSString::from_str("/System/Applications/System Settings.app"));
    render_png(&icon)
}

/// Rendert ein Bild auf 64x64 px und liefert eine `data:image/png;base64,...` URL.
fn render_png(image: &NSImage) -> Option<String> {
    const PX: isize = 64;
    unsafe {
        let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            PX,
            PX,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )?;
        let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&ctx));
        image.drawInRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(PX as f64, PX as f64)));
        ctx.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        let data = rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(data.to_vec());
        Some(format!("data:image/png;base64,{b64}"))
    }
}
