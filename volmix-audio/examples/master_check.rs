//! Prüfschritt im Mac-Bau: die Umleitung für Plugins am Master mit echtem Core Audio
//! ausprobieren (siehe `volmix_audio::check_master`). Spielt dabei einen leisen Ton ab.
//!
//! `cargo run --release -p volmix-audio --example master_check`

#[cfg(target_os = "macos")]
fn main() {
    println!("### Master-Prüfung\n");
    volmix_audio::check_master(|line| println!("- {line}"));
}

#[cfg(not(target_os = "macos"))]
fn main() {}
