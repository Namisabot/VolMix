//! Prüfschritt im Mac-Bau: lädt alle Effekt-Plugins auf diesem Mac (Audio Units, VST3,
//! CLAP), baut ihr Fenster (ohne es zu zeigen) und schickt einen Prüfton durch. Gibt
//! Tabellen in Markdown aus.
//!
//! `cargo run --release -p volmix-audio --example plugin_check [-- <Hersteller>]`

#[cfg(target_os = "macos")]
fn main() {
    // Die Suche nach VST3 und CLAP startet dieses Programm noch einmal als Such-Prozess.
    if let Some(code) = volmix_audio::scan::child_main() {
        std::process::exit(code);
    }
    // Jedes VST3- und CLAP-Plugin wird in einem eigenen Prozess geprüft.
    if let Some(code) = volmix_audio::check_child_main() {
        std::process::exit(code);
    }
    let maker = std::env::args().nth(1);
    // VST3 und CLAP zuerst: Verspätete Rückmeldungen der vielen Audio Units sollen
    // deren Prüfung nicht stören. Danach noch kurz abwarten, was nachkommt.
    let files = volmix_audio::check_file_plugins(maker.as_deref());
    let checks = volmix_audio::check_plugins(maker.as_deref());
    let late = volmix_audio::settle(2.0);
    let count = |checks: &[volmix_audio::PluginCheck],
                 word: &str,
                 f: fn(&volmix_audio::PluginCheck) -> &str| {
        checks.iter().filter(|c| f(c).contains(word)).count()
    };
    let errors = |checks: &[volmix_audio::PluginCheck]| {
        checks
            .iter()
            .filter(|c| {
                c.sound.contains("error") || c.sound.contains("not ready") || c.sound.contains('⚠')
            })
            .count()
    };
    println!("### Plugin-Prüfung: {} Audio Units\n", checks.len());
    println!(
        "Eigene Oberfläche: {}, klassische Regler-Ansicht: {}, AUGenericViewController: {}, leer: {}, nicht geladen: {}. Ton ändert sich ab Werk: {}, unverändert ab Werk: {}, Fehler: {}.\n",
        count(&checks, "plugin view", |c| &c.window),
        count(&checks, "classic", |c| &c.window),
        count(&checks, "AUGenericViewController", |c| &c.window),
        count(&checks, "empty", |c| &c.window),
        count(&checks, "not loaded", |c| &c.window),
        count(&checks, "changes sound", |c| &c.sound),
        count(&checks, "unchanged", |c| &c.sound),
        errors(&checks),
    );
    table(&checks);

    println!(
        "\n### Plugin-Prüfung: {} VST3- und CLAP-Plugins\n",
        files.len()
    );
    println!(
        "Eigene Oberfläche: {}, ohne Fenster: {}, nicht geladen: {}. Ton ändert sich ab Werk: {}, unverändert ab Werk: {}, Fehler: {}.\n",
        count(&files, "plugin view", |c| &c.window),
        count(&files, "no window", |c| &c.window),
        count(&files, "not loaded", |c| &c.window),
        count(&files, "changes sound", |c| &c.sound),
        count(&files, "unchanged", |c| &c.sound),
        errors(&files),
    );
    table(&files);
    if !late.is_empty() {
        println!("\n### Nach den Prüfungen\n");
        for e in &late {
            println!("- ⚠ {e}");
        }
    }
}

#[cfg(target_os = "macos")]
fn table(checks: &[volmix_audio::PluginCheck]) {
    if checks.is_empty() {
        return;
    }
    println!("| Plugin | Hersteller | Kennung | Fenster | Ton |");
    println!("|---|---|---|---|---|");
    for c in checks {
        println!(
            "| {} | {} | `{}` | {} | {} |",
            c.name, c.maker, c.id, c.window, c.sound
        );
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Nur auf dem Mac.");
}
