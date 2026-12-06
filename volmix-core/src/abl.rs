//! Kanalzahl aus einer AudioBufferList, die als Bytes vorliegt (Core-Audio-Eigenschaft
//! „Stream-Konfiguration“).
//!
//! Layout auf 64-Bit-Macs: `u32` Anzahl Puffer, 4 Byte Füllung, dann je Puffer 16 Byte
//! (`u32` Kanäle, `u32` Größe, 8 Byte Zeiger). Die macOS-Seite prüft beim Übersetzen,
//! dass diese Werte stimmen.

/// Abstand des ersten Puffers vom Anfang.
pub const FIRST_BUFFER: usize = 8;
/// Größe eines Puffer-Eintrags.
pub const BUFFER_SIZE: usize = 16;

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    let b = bytes.get(at..end)?;
    Some(u32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
}

/// Summe der Kanäle aller Puffer. Unvollständige oder unsinnige Daten ergeben eine
/// kleinere Zahl, aber nie einen Absturz.
pub fn channel_count(bytes: &[u8]) -> u32 {
    let Some(n) = read_u32(bytes, 0) else { return 0 };
    let mut total: u32 = 0;
    for i in 0..n as usize {
        let Some(at) = i.checked_mul(BUFFER_SIZE).and_then(|x| x.checked_add(FIRST_BUFFER)) else { break };
        let Some(ch) = read_u32(bytes, at) else { break };
        total = total.saturating_add(ch);
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(channels: &[u32]) -> Vec<u8> {
        let mut v = (channels.len() as u32).to_ne_bytes().to_vec();
        v.extend([0u8; 4]);
        for &c in channels {
            v.extend(c.to_ne_bytes());
            v.extend(4096u32.to_ne_bytes());
            v.extend([0u8; 8]);
        }
        v
    }

    #[test]
    fn counts_channels() {
        assert_eq!(channel_count(&list(&[])), 0);
        assert_eq!(channel_count(&list(&[2])), 2);
        assert_eq!(channel_count(&list(&[1, 1, 6])), 8);
    }

    #[test]
    fn broken_data_is_harmless() {
        assert_eq!(channel_count(&[]), 0);
        assert_eq!(channel_count(&[1, 0]), 0);
        // Behauptet 3 Puffer, enthält aber nur einen.
        let mut v = list(&[2]);
        v[0..4].copy_from_slice(&3u32.to_ne_bytes());
        assert_eq!(channel_count(&v), 2);
        // Riesige Zahlen laufen nicht über.
        assert_eq!(channel_count(&list(&[u32::MAX, 5])), u32::MAX);
        // Riesige Pufferanzahl bei kurzen Daten.
        let mut huge = list(&[1]);
        huge[0..4].copy_from_slice(&u32::MAX.to_ne_bytes());
        assert_eq!(channel_count(&huge), 1);
    }
}
