//! Dauertest (Soak): simuliert lange Betriebszeiten mit vielen zufälligen Ereignissen
//! (Apps starten und beenden, Ton an und aus, Regler, Stummschalten, Ausblenden,
//! Gerätewechsel, Fehler) und prüft nach jedem Schritt alle Regeln.
//!
//! Läuft nur auf Wunsch, z. B. 5 Minuten:
//! `SOAK_SECONDS=300 cargo test --release -p volmix-core --features testing --test soak -- --ignored --nocapture`
//! Mit `SOAK_SEED=<Zahl>` lässt sich ein Durchlauf genau wiederholen.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use volmix_core::fake::{ByteReader, Rng, World, check_render};

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.trim().parse().ok()
}

#[test]
#[ignore = "Dauertest: läuft im Ablauf „Lange Tests“ oder per Hand"]
fn soak() {
    let total = Duration::from_secs(env_u64("SOAK_SECONDS").unwrap_or(60));
    let base = env_u64("SOAK_SEED").unwrap_or_else(|| {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64)
    });
    println!("Dauertest: {} s, Startwert SOAK_SEED={base}", total.as_secs());

    let start = Instant::now();
    let mut rng = Rng::new(base);
    let (mut runs, mut steps, mut renders) = (0u64, 0u64, 0u64);
    while start.elapsed() < total {
        let seed = rng.next_u64();
        let fail = |what: String| -> ! { panic!("SOAK_SEED={base}, Durchlauf {runs}: {what}") };
        let mut world = World::new(4 + (seed % 20) as u8);
        let mut r = Rng::new(seed);
        for i in 0..20_000u32 {
            let op = r.op();
            if let Err(e) = world.apply(op) {
                fail(format!("Schritt {i}, {op:?}: {e}"));
            }
            if i % 5_000 == 4_999
                && let Err(e) = world.settle()
            {
                fail(format!("Ruhephase nach Schritt {i}: {e}"));
            }
        }
        steps += 20_000;
        if let Err(e) = world.check_backoff() {
            fail(e);
        }
        for _ in 0..2_000 {
            let bytes = r.bytes(1024);
            if let Err(e) = check_render(&mut ByteReader::new(&bytes)) {
                fail(format!("Tonberechnung: {e}"));
            }
        }
        renders += 2_000;
        runs += 1;
    }
    println!("Fertig: {runs} Durchläufe, {steps} Schritte, {renders} Tonberechnungen, alle Regeln eingehalten.");
}
