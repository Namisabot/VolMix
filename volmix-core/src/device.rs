//! Kleine Regeln rund um Ausgabegeräte und Core-Audio-Fehlercodes.

/// Präfix der UIDs von VolMix' eigenen (privaten) Aggregate Devices.
pub const OWN_UID_PREFIX: &str = "volmix-";

/// Vier Buchstaben als Zahl, so wie Core Audio viele Werte kodiert.
pub const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

pub const TRANSPORT_BUILTIN: u32 = fourcc(b"bltn");
pub const TRANSPORT_BLUETOOTH: u32 = fourcc(b"blue");
pub const TRANSPORT_BLUETOOTH_LE: u32 = fourcc(b"blea");
pub const TRANSPORT_USB: u32 = fourcc(b"usb ");
pub const TRANSPORT_HDMI: u32 = fourcc(b"hdmi");
pub const TRANSPORT_DISPLAYPORT: u32 = fourcc(b"dprt");
pub const TRANSPORT_AIRPLAY: u32 = fourcc(b"airp");

/// Art des Geräts für das passende Symbol in der Oberfläche.
pub fn kind(transport: u32) -> &'static str {
    match transport {
        TRANSPORT_BUILTIN => "builtin",
        TRANSPORT_BLUETOOTH | TRANSPORT_BLUETOOTH_LE => "bluetooth",
        TRANSPORT_USB => "usb",
        TRANSPORT_HDMI | TRANSPORT_DISPLAYPORT => "hdmi",
        TRANSPORT_AIRPLAY => "airplay",
        _ => "other",
    }
}

/// Soll ein Gerät in der Geräteauswahl erscheinen? Nur Geräte mit Ausgang, die nicht
/// versteckt sind und nicht von VolMix selbst stammen.
pub fn is_listed(output_channels: u32, hidden: bool, uid: &str) -> bool {
    output_channels > 0 && !hidden && !uid.starts_with(OWN_UID_PREFIX)
}

/// Gesamtlautstärke aus links/rechts, falls das Gerät keinen Gesamtwert hat.
pub fn combine(left: Option<f32>, right: Option<f32>) -> Option<f32> {
    match (left, right) {
        (Some(l), Some(r)) => Some((l + r) / 2.0),
        (Some(v), None) | (None, Some(v)) => Some(v),
        (None, None) => None,
    }
}

/// Core-Audio-Fehlercode lesbar machen: Viele Codes sind vier Buchstaben (z. B. 'who?').
pub fn status_text(status: i32) -> String {
    let b = status.to_be_bytes();
    if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') && b[0] != b' ' {
        format!("'{}'", String::from_utf8_lossy(&b))
    } else {
        status.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        assert_eq!(kind(TRANSPORT_BUILTIN), "builtin");
        assert_eq!(kind(TRANSPORT_BLUETOOTH), "bluetooth");
        assert_eq!(kind(TRANSPORT_BLUETOOTH_LE), "bluetooth");
        assert_eq!(kind(TRANSPORT_USB), "usb");
        assert_eq!(kind(TRANSPORT_HDMI), "hdmi");
        assert_eq!(kind(TRANSPORT_DISPLAYPORT), "hdmi");
        assert_eq!(kind(TRANSPORT_AIRPLAY), "airplay");
        assert_eq!(kind(0), "other");
        assert_eq!(TRANSPORT_BUILTIN, 0x626c746e);
        assert_eq!(TRANSPORT_USB, 0x75736220);
    }

    #[test]
    fn listing() {
        assert!(is_listed(2, false, "BuiltInSpeakerDevice"));
        assert!(!is_listed(0, false, "BuiltInMicrophoneDevice"));
        assert!(!is_listed(2, true, "Hidden"));
        assert!(!is_listed(2, false, "volmix-1234"));
    }

    #[test]
    fn combining() {
        assert_eq!(combine(Some(0.2), Some(0.4)), Some(0.3));
        assert_eq!(combine(Some(0.2), None), Some(0.2));
        assert_eq!(combine(None, Some(0.4)), Some(0.4));
        assert_eq!(combine(None, None), None);
    }

    #[test]
    fn status_texts() {
        assert_eq!(status_text(fourcc(b"who?") as i32), "'who?'");
        assert_eq!(status_text(fourcc(b"nope") as i32), "'nope'");
        assert_eq!(status_text(fourcc(b"!dat") as i32), "'!dat'");
        assert_eq!(status_text(-50), "-50");
        assert_eq!(status_text(0), "0");
        assert_eq!(status_text(fourcc(b" ab ") as i32), fourcc(b" ab ").to_string());
    }
}
