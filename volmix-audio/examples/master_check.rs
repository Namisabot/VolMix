//! Prüfschritt im Mac-Bau: die Umleitung für Plugins am Master mit echtem Core Audio
//! ausprobieren (siehe `volmix_audio::check_master`). Spielt dabei einen leisen Ton ab.
//!
//! `cargo run --release -p volmix-audio --example master_check`

#[cfg(target_os = "macos")]
fn main() {
    println!("### Master-Prüfung\n");
    let start = std::time::Instant::now();
    volmix_audio::check_master(|line| println!("- [{:.1} s] {line}", start.elapsed().as_secs_f64()));
}

#[cfg(not(target_os = "macos"))]
fn main() {}
