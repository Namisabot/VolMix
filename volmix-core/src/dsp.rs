//! Tonverarbeitung in Echtzeit: die Lautstärke einer App mit sanfter Rampe anwenden.
//!
//! Läuft im Audio-Thread: keine Speicher-Anforderung, keine Sperren, kein Absturz bei
//! ungewöhnlichen Puffern. Alle Zugriffe sind geprüft.

/// Schrittweite der Rampe pro Frame: von 0 auf 1 in 1440 Frames (30 ms bei 48 kHz).
/// Verhindert Knacken, wenn sich die Lautstärke ändert.
pub const RAMP_STEP: f32 = 1.0 / 1440.0;

/// Verstärkung auf 0.0 ... 1.0 begrenzen; ungültige Werte werden 0 (stumm).
#[inline]
pub fn sane(gain: f32) -> f32 {
    if gain.is_finite() { gain.clamp(0.0, 1.0) } else { 0.0 }
}

/// Ein Schritt der Rampe von `g` in Richtung `target`.
#[inline]
pub fn step(g: f32, target: f32) -> f32 {
    g + (target - g).clamp(-RAMP_STEP, RAMP_STEP)
}

/// Ein Kanal in einem (evtl. verschachtelten) Puffer.
#[derive(Clone, Copy, Debug)]
pub struct ChanRef<'a> {
    data: &'a [f32],
    offset: usize,
    stride: usize,
}

impl<'a> ChanRef<'a> {
    /// Kanal `channel` eines Puffers mit `channels` verschachtelten Kanälen.
    pub fn new(data: &'a [f32], channels: usize, channel: usize) -> Option<Self> {
        (channels > 0 && channel < channels).then_some(Self { data, offset: channel, stride: channels })
    }

    /// Anzahl vollständiger Frames.
    pub fn frames(&self) -> usize {
        self.data.len() / self.stride
    }

    /// Sample im Frame `frame`, falls vorhanden.
    #[inline]
    pub fn get(&self, frame: usize) -> Option<f32> {
        if frame < self.frames() { self.data.get(self.offset + frame * self.stride).copied() } else { None }
    }
}

/// Sucht den absoluten Kanal `ch` (ab 0) in einer Liste von Puffern `(Daten, Kanalzahl)`.
pub fn find_channel<'a>(buffers: impl IntoIterator<Item = (&'a [f32], usize)>, ch: usize) -> Option<ChanRef<'a>> {
    let mut base = 0usize;
    for (data, channels) in buffers {
        let end = base.saturating_add(channels);
        if ch < end {
            return ChanRef::new(data, channels, ch - base);
        }
        base = end;
    }
    None
}

/// Die beiden Kanäle des Taps (Stereo-Mixdown der App). Sie liegen hinter den
/// `skip_in` Eingangskanälen des Geräts. Gibt es nur einen, wird er für beide genutzt.
pub fn tap_pair<'a, I>(inputs: I, skip_in: usize) -> (Option<ChanRef<'a>>, Option<ChanRef<'a>>)
where
    I: IntoIterator<Item = (&'a [f32], usize)> + Clone,
{
    let left = find_channel(inputs.clone(), skip_in);
    let right = find_channel(inputs, skip_in.saturating_add(1)).or(left);
    (left, right)
}

/// Auf welche Ausgangskanäle (absolut, ab 0) links und rechts gehen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub out_l: usize,
    pub out_r: usize,
}

impl Route {
    /// Aus den bevorzugten Stereo-Kanälen des Geräts (macOS zählt ab 1).
    pub fn from_preferred(stereo: [u32; 2]) -> Self {
        Self { out_l: stereo[0].saturating_sub(1) as usize, out_r: stereo[1].saturating_sub(1) as usize }
    }
}

/// Schreibt einen Ausgabepuffer mit `channels` verschachtelten Kanälen; `base` ist die
/// absolute Nummer seines ersten Kanals. Kanäle ohne Quelle werden still (0).
/// Gibt die Verstärkung am Ende des Puffers zurück.
#[allow(clippy::too_many_arguments)]
pub fn render_buffer(
    out: &mut [f32],
    channels: usize,
    base: usize,
    route: Route,
    tap_l: Option<ChanRef>,
    tap_r: Option<ChanRef>,
    start: f32,
    target: f32,
) -> f32 {
    let target = sane(target);
    let mut g = sane(start);
    if channels == 0 {
        out.fill(0.0);
        return g;
    }
    let frames = out.len() / channels;
    for (f, row) in out.chunks_exact_mut(channels).enumerate() {
        g = step(g, target);
        for (c, sample) in row.iter_mut().enumerate() {
            let oc = base.saturating_add(c);
            let src = if oc == route.out_l {
                tap_l
            } else if oc == route.out_r {
                tap_r
            } else {
                None
            };
            *sample = match src.and_then(|s| s.get(f)) {
                Some(x) if x.is_finite() => x * g,
                _ => 0.0,
            };
        }
    }
    out[frames * channels..].fill(0.0);
    g
}

/// Verarbeitet alle Ausgabepuffer eines Durchgangs und gibt die neue aktuelle
/// Verstärkung zurück (für den nächsten Durchgang).
pub fn render_all<'a, 'b, I, O>(inputs: I, outputs: O, skip_in: usize, route: Route, start: f32, target: f32) -> f32
where
    I: IntoIterator<Item = (&'a [f32], usize)> + Clone,
    O: IntoIterator<Item = (&'b mut [f32], usize)>,
{
    let (tap_l, tap_r) = tap_pair(inputs, skip_in);
    render_sources(outputs, route, tap_l, tap_r, start, target)
}

/// Wie [`render_all`], aber mit schon gewählten Quellen für links und rechts (z. B. nach
/// den Plugins).
pub fn render_sources<'b, O>(outputs: O, route: Route, tap_l: Option<ChanRef>, tap_r: Option<ChanRef>, start: f32, target: f32) -> f32
where
    O: IntoIterator<Item = (&'b mut [f32], usize)>,
{
    let mut base = 0usize;
    let mut end = sane(start);
    for (out, channels) in outputs {
        let has_frames = channels > 0 && out.len() >= channels;
        let g = render_buffer(out, channels, base, route, tap_l, tap_r, start, target);
        if has_frames {
            end = g;
        }
        base = base.saturating_add(channels);
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Route = Route { out_l: 0, out_r: 1 };

    #[test]
    fn sane_and_step() {
        assert_eq!(sane(f32::NAN), 0.0);
        assert_eq!(sane(f32::INFINITY), 0.0);
        assert_eq!(sane(2.0), 1.0);
        assert_eq!(sane(-1.0), 0.0);
        assert_eq!(sane(0.5), 0.5);
        assert_eq!(step(0.0, 1.0), RAMP_STEP);
        assert_eq!(step(1.0, 0.0), 1.0 - RAMP_STEP);
        assert_eq!(step(0.5, 0.5), 0.5);
        assert_eq!(step(0.5, 0.5 + RAMP_STEP / 2.0), 0.5 + RAMP_STEP / 2.0);
    }

    #[test]
    fn chanref_basics() {
        let data = [1.0, 2.0, 3.0, 4.0, 5.0];
        assert!(ChanRef::new(&data, 0, 0).is_none());
        assert!(ChanRef::new(&data, 2, 2).is_none());
        let c = ChanRef::new(&data, 2, 1).unwrap();
        assert_eq!(c.frames(), 2); // das 5. Sample ist kein voller Frame
        assert_eq!(c.get(0), Some(2.0));
        assert_eq!(c.get(1), Some(4.0));
        assert_eq!(c.get(2), None);
    }

    #[test]
    fn find_channels_across_buffers() {
        let a = [0.0f32; 4]; // 2 Kanäle
        let b = [0.0f32; 6]; // 3 Kanäle
        let bufs = [(&a[..], 2usize), (&b[..], 3usize)];
        assert!(find_channel(bufs, 1).is_some());
        let c = find_channel(bufs, 3).unwrap();
        assert_eq!((c.offset, c.stride), (1, 3));
        assert!(find_channel(bufs, 5).is_none());
        // Riesige Kanalzahlen dürfen nicht überlaufen.
        let weird = [(&a[..], usize::MAX), (&b[..], 3)];
        assert!(find_channel(weird, usize::MAX - 1).is_some());
        assert!(find_channel(weird, usize::MAX).is_none());
    }

    #[test]
    fn tap_pair_mono_and_stereo() {
        let dev_in = [9.0f32; 2]; // 1 Eingangskanal des Geräts
        let tap = [1.0f32, 2.0, 1.0, 2.0];
        let bufs = [(&dev_in[..], 1usize), (&tap[..], 2usize)];
        let (l, r) = tap_pair(bufs, 1);
        assert_eq!(l.unwrap().get(0), Some(1.0));
        assert_eq!(r.unwrap().get(0), Some(2.0));
        let mono = [5.0f32; 3];
        let (l, r) = tap_pair([(&mono[..], 1usize)], 0);
        assert_eq!(l.unwrap().get(0), Some(5.0));
        assert_eq!(r.unwrap().get(0), Some(5.0));
        let (l, r) = tap_pair([(&mono[..], 1usize)], 4);
        assert!(l.is_none() && r.is_none());
    }

    #[test]
    fn route_from_preferred() {
        assert_eq!(Route::from_preferred([1, 2]), R);
        assert_eq!(Route::from_preferred([3, 4]), Route { out_l: 2, out_r: 3 });
        assert_eq!(Route::from_preferred([0, 0]), Route { out_l: 0, out_r: 0 });
    }

    #[test]
    fn steady_gain_scales_interleaved_stereo() {
        let input = [0.5f32, -0.5, 1.0, -1.0];
        let mut out = [9.0f32; 4];
        let end = render_all([(&input[..], 2usize)], [(&mut out[..], 2usize)], 0, R, 0.25, 0.25);
        assert_eq!(end, 0.25);
        assert_eq!(out, [0.125, -0.125, 0.25, -0.25]);
    }

    #[test]
    fn ramp_moves_at_most_one_step_per_frame() {
        let input = [1.0f32; 2000];
        let mut out = [0.0f32; 2000];
        let end = render_all([(&input[..], 1usize)], [(&mut out[..], 1usize)], 0, R, 0.0, 1.0);
        assert!((end - 1.0).abs() < 1e-6, "Rampe erreicht das Ziel: {end}");
        for w in out.windows(2) {
            assert!(w[1] - w[0] <= RAMP_STEP + 1e-6);
            assert!(w[1] >= w[0]);
        }
        assert!((out[0] - RAMP_STEP).abs() < 1e-7);
    }

    #[test]
    fn non_interleaved_output_and_extra_channels_are_silent() {
        let tap = [1.0f32, 1.0, 1.0, 1.0, 1.0, 1.0]; // 2 Kanäle, 3 Frames
        let mut l = [7.0f32; 3];
        let mut r = [7.0f32; 3];
        let mut extra = [7.0f32; 3];
        let route = Route { out_l: 0, out_r: 1 };
        let end = render_all(
            [(&tap[..], 2usize)],
            [(&mut l[..], 1usize), (&mut r[..], 1usize), (&mut extra[..], 1usize)],
            0,
            route,
            1.0,
            1.0,
        );
        assert_eq!(end, 1.0);
        assert_eq!(l, [1.0; 3]);
        assert_eq!(r, [1.0; 3]);
        assert_eq!(extra, [0.0; 3]);
    }

    #[test]
    fn shorter_input_and_partial_frames_are_zeroed() {
        let tap = [1.0f32, 1.0]; // 1 Frame Stereo
        let mut out = [5.0f32; 7]; // 3 volle Frames + 1 Rest-Sample
        render_all([(&tap[..], 2usize)], [(&mut out[..], 2usize)], 0, R, 1.0, 1.0);
        assert_eq!(out, [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn invalid_values_never_produce_noise() {
        let tap = [f32::NAN, f32::INFINITY, 0.5, 0.5];
        let mut out = [3.0f32; 4];
        let end = render_all([(&tap[..], 2usize)], [(&mut out[..], 2usize)], 0, R, f32::NAN, f32::NAN);
        assert_eq!(end, 0.0);
        assert!(out.iter().all(|x| x.is_finite()));
        assert_eq!(out[0], 0.0);
        assert_eq!(out[1], 0.0);
    }

    #[test]
    fn zero_channel_buffers_and_missing_tap() {
        let mut out = [4.0f32; 4];
        let end = render_all(std::iter::empty::<(&[f32], usize)>(), [(&mut out[..], 0usize)], 0, R, 0.5, 1.0);
        assert_eq!(end, 0.5); // kein Frame verarbeitet
        assert_eq!(out, [0.0; 4]);
        let mut out2 = [4.0f32; 4];
        render_all(std::iter::empty::<(&[f32], usize)>(), [(&mut out2[..], 2usize)], 0, R, 1.0, 1.0);
        assert_eq!(out2, [0.0; 4]);
    }

    #[test]
    fn same_left_and_right_channel() {
        let tap = [1.0f32, 2.0];
        let mut out = [0.0f32; 2];
        render_all([(&tap[..], 2usize)], [(&mut out[..], 2usize)], 0, Route { out_l: 0, out_r: 0 }, 1.0, 1.0);
        assert_eq!(out, [1.0, 0.0]);
    }
}
