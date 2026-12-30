//! In welcher Reihenfolge die Presets kommen: gemischt, jedes einmal, bevor eins wieder
//! drankommt; „voriges“ geht den Weg zurück, den man gekommen ist.

use std::collections::HashSet;

/// So viele gezeigte Presets merkt sich „voriges“.
const MAX_HISTORY: usize = 200;

#[derive(Debug, Default)]
pub struct Sequence {
    /// Was noch drankommt, das nächste am Ende.
    upcoming: Vec<String>,
    all: Vec<String>,
    /// Gezeigte Presets, das neueste am Ende.
    history: Vec<String>,
    /// So viele Schritte ist man in der Geschichte zurückgegangen.
    back: usize,
    /// Presets, die sich nicht laden ließen: bleiben weg, bis die Quellen sich ändern.
    failed: HashSet<String>,
    seed: u64,
}

impl Sequence {
    pub fn new(seed: u64) -> Self {
        Self { seed: seed | 1, ..Self::default() }
    }

    fn random(&mut self) -> u64 {
        // xorshift64*
        self.seed ^= self.seed >> 12;
        self.seed ^= self.seed << 25;
        self.seed ^= self.seed >> 27;
        self.seed.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Neue Liste der Presets (die Quellen haben sich geändert). Was gerade gezeigt wird,
    /// bleibt in der Geschichte, solange es das Preset noch gibt.
    pub fn set(&mut self, ids: impl IntoIterator<Item = String>) {
        self.all = ids.into_iter().collect();
        self.failed.clear();
        let known: HashSet<&str> = self.all.iter().map(String::as_str).collect();
        self.history.retain(|id| known.contains(id.as_str()));
        self.back = self.back.min(self.history.len().saturating_sub(1));
        self.upcoming.clear();
    }

    /// So viele Presets stehen zur Wahl.
    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Das Preset, das gerade dran ist.
    pub fn current(&self) -> Option<&str> {
        self.history.len().checked_sub(1 + self.back).map(|i| self.history[i].as_str())
    }

    fn shuffle(&mut self) {
        let current = self.current().map(str::to_owned);
        let mut ids: Vec<String> = self.all.iter().filter(|id| !self.failed.contains(*id)).cloned().collect();
        for i in (1..ids.len()).rev() {
            let j = (self.random() % (i as u64 + 1)) as usize;
            ids.swap(i, j);
        }
        // Nicht dasselbe Preset zweimal hintereinander (das nächste steht am Ende).
        if ids.len() > 1 && ids.last() == current.as_ref() {
            let last = ids.len() - 1;
            ids.swap(0, last);
        }
        self.upcoming = ids;
    }

    /// Das nächste Preset: vorwärts durch die Geschichte, wenn man zurückgegangen war, sonst
    /// ein neues.
    pub fn next(&mut self) -> Option<String> {
        if self.back > 0 {
            self.back -= 1;
            return self.current().map(str::to_owned);
        }
        if self.upcoming.is_empty() {
            self.shuffle();
        }
        let id = self.upcoming.pop()?;
        self.history.push(id.clone());
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
        Some(id)
    }

    /// Das Preset davor; am Anfang der Geschichte bleibt es beim ersten.
    pub fn previous(&mut self) -> Option<String> {
        if self.back + 1 < self.history.len() {
            self.back += 1;
        }
        self.current().map(str::to_owned)
    }

    /// `id` ließ sich nicht laden: es kommt nicht wieder dran.
    pub fn failed(&mut self, id: &str) {
        self.failed.insert(id.to_owned());
        self.upcoming.retain(|u| u != id);
        // Aus der Geschichte nehmen, ohne die Stelle zu verlieren, an der man steht.
        let at = self.history.len().saturating_sub(1 + self.back);
        let mut i = 0;
        let mut removed_after = 0;
        self.history.retain(|h| {
            let keep = h != id;
            if !keep && i > at {
                removed_after += 1;
            }
            i += 1;
            keep
        });
        self.back = self.back.saturating_sub(removed_after).min(self.history.len().saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq(n: usize) -> Sequence {
        let mut s = Sequence::new(42);
        s.set((0..n).map(|i| format!("p{i}")));
        s
    }

    #[test]
    fn every_preset_once_before_any_comes_again() {
        let mut s = seq(10);
        assert_eq!(s.len(), 10);
        assert_eq!(s.current(), None);
        let first: Vec<String> = (0..10).map(|_| s.next().unwrap()).collect();
        let mut sorted = first.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 10);
        // Die zweite Runde beginnt nicht mit dem letzten der ersten.
        for _ in 0..50 {
            let before = s.current().unwrap().to_owned();
            assert_ne!(s.next().unwrap(), before);
        }
        // Gemischt, nicht sortiert
        assert_ne!(first, (0..10).map(|i| format!("p{i}")).collect::<Vec<_>>());
    }

    #[test]
    fn previous_walks_back_and_next_forward_again() {
        let mut s = seq(5);
        let a = s.next().unwrap();
        let b = s.next().unwrap();
        let c = s.next().unwrap();
        assert_eq!(s.previous().as_deref(), Some(b.as_str()));
        assert_eq!(s.previous().as_deref(), Some(a.as_str()));
        assert_eq!(s.previous().as_deref(), Some(a.as_str()), "am Anfang bleibt es");
        assert_eq!(s.current(), Some(a.as_str()));
        assert_eq!(s.next().as_deref(), Some(b.as_str()));
        assert_eq!(s.next().as_deref(), Some(c.as_str()));
        let d = s.next().unwrap();
        assert!(![a, b, c].contains(&d));
    }

    #[test]
    fn empty_and_single() {
        let mut s = seq(0);
        assert!(s.is_empty());
        assert_eq!(s.next(), None);
        assert_eq!(s.previous(), None);
        let mut s = seq(1);
        assert_eq!(s.next().as_deref(), Some("p0"));
        assert_eq!(s.next().as_deref(), Some("p0"));
        assert_eq!(s.previous().as_deref(), Some("p0"));
    }

    #[test]
    fn failed_presets_stay_away() {
        let mut s = seq(4);
        let a = s.next().unwrap();
        let b = s.next().unwrap();
        s.failed(&b);
        assert_eq!(s.current(), Some(a.as_str()));
        for _ in 0..20 {
            assert_ne!(s.next().unwrap(), b);
        }
        // Scheitern alle, kommt nichts mehr.
        let mut s = seq(2);
        s.failed("p0");
        s.failed("p1");
        assert_eq!(s.next(), None);
        assert_eq!(s.current(), None);
        // Zurückgegangen, dann scheitert ein späteres: man bleibt, wo man steht.
        let mut s = seq(5);
        let a = s.next().unwrap();
        let b = s.next().unwrap();
        let c = s.next().unwrap();
        s.previous();
        s.previous();
        assert_eq!(s.current(), Some(a.as_str()));
        s.failed(&c);
        assert_eq!(s.current(), Some(a.as_str()));
        assert_eq!(s.next().as_deref(), Some(b.as_str()));
        s.failed(&a);
        assert_eq!(s.current(), Some(b.as_str()));
    }

    #[test]
    fn a_new_list_keeps_what_still_exists() {
        let mut s = seq(3);
        let a = s.next().unwrap();
        let other = (0..3).map(|i| format!("p{i}")).find(|id| *id != a).unwrap();
        s.failed(&other);
        s.set(vec![a.clone(), "new".to_owned(), other]);
        assert_eq!(s.current(), Some(a.as_str()));
        let mut seen = HashSet::new();
        for _ in 0..12 {
            seen.insert(s.next().unwrap());
        }
        assert_eq!(seen.len(), 3, "auch das früher gescheiterte bekommt eine neue Chance");
        s.set(vec!["other".to_owned()]);
        assert_eq!(s.current(), None);
        assert_eq!(s.next().as_deref(), Some("other"));
    }

    #[test]
    fn history_is_bounded() {
        let mut s = seq(3);
        for _ in 0..MAX_HISTORY * 2 {
            s.next();
        }
        assert_eq!(s.history.len(), MAX_HISTORY);
    }
}
