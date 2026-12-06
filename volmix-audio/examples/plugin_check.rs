//! Prüfschritt im Mac-Bau: lädt alle Effekt-Audio-Units auf diesem Mac, baut ihr
//! Fenster (ohne es zu zeigen) und schickt einen Prüfton durch. Gibt eine Tabelle in
//! Markdown aus.
//!
//! `cargo run --release -p volmix-audio --example plugin_check [-- <Hersteller>]`

#[cfg(target_os = "macos")]
fn main() {
    let maker = std::env::args().nth(1);
    let checks = volmix_audio::check_plugins(maker.as_deref());
    let count = |word: &str, f: fn(&volmix_audio::PluginCheck) -> &str| checks.iter().filter(|c| f(c).contains(word)).count();
    println!("### Plugin-Prüfung: {} Audio Units\n", checks.len());
    println!(
        "Eigene Oberfläche: {}, klassische Regler-Ansicht: {}, AUGenericViewController: {}, leer: {}, nicht geladen: {}. Ton ändert sich ab Werk: {}, unverändert ab Werk: {}, Fehler: {}.\n",
        count("plugin view", |c| &c.window),
        count("classic", |c| &c.window),
        count("AUGenericViewController", |c| &c.window),
        count("empty", |c| &c.window),
        count("not loaded", |c| &c.window),
        count("changes sound", |c| &c.sound),
        count("unchanged", |c| &c.sound),
        checks.iter().filter(|c| c.sound.contains("error") || c.sound.contains("not ready") || c.sound.contains('⚠')).count(),
    );
    println!("| Plugin | Hersteller | Kennung | Fenster | Ton |");
    println!("|---|---|---|---|---|");
    for c in &checks {
        println!("| {} | {} | `{}` | {} | {} |", c.name, c.maker, c.id, c.window, c.sound);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Nur auf dem Mac.");
}
