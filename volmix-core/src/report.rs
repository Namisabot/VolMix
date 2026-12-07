//! Fehlerbericht: eine Textdatei, die man weitergeben kann, wenn etwas nicht klappt.
//!
//! Sie enthält die Version von VolMix und macOS, den Zustand des Mixers (nur Apps, an
//! denen VolMix etwas ändert) und das Protokoll (siehe [`crate::journal`]). Darin stehen
//! die Namen dieser Apps und der benutzten Plugins. Gerätenamen und -kennungen stehen
//! nicht darin, der Benutzerordner wird zu „~“. Meldungen, die Plugins selbst schreiben
//! ([`PLUGIN_MESSAGES`]), bleiben im Protokoll auf dem Mac, aber nicht im Bericht.

use std::time::SystemTime;

use crate::journal::time_text;

/// So viele Protokollzeilen kommen in den Bericht.
pub const LOG_LINES: usize = 400;

/// Herkunft (`target` im `log`-Crate) für Meldungen, die ein Plugin selbst schreibt.
/// Plugins können dort beliebigen Text hineinschreiben (etwa den Namen, auf den sie
/// lizenziert sind). Darum stehen sie nur im Protokoll auf dem Mac, nicht im Bericht.
pub const PLUGIN_MESSAGES: &str = "volmix_plugin_says";

/// Eine Protokollzeile („Datum Zeit Stufe Herkunft: Text“) mit einer Meldung eines Plugins?
/// Das Protokoll kürzt die Herkunft um „volmix_“ (siehe [`crate::journal`]).
fn from_plugin(line: &str) -> bool {
    let origin = PLUGIN_MESSAGES.strip_prefix("volmix_").unwrap_or(PLUGIN_MESSAGES);
    line.split_whitespace().nth(3).and_then(|t| t.strip_suffix(':')) == Some(origin)
}

/// Woher der Bericht stammt.
pub struct About<'a> {
    /// z. B. „0.8.0“ oder „0.8.1-snapshot.33“
    pub version: &'a str,
    /// Commit einer Testversion
    pub commit: Option<&'a str>,
    /// z. B. „26.6“
    pub os: &'a str,
    /// z. B. „aarch64“
    pub arch: &'a str,
    /// Benutzerordner (wird im Bericht durch „~“ ersetzt)
    pub home: Option<&'a str>,
}

/// „VolMix-Bugreport-2026-12-06-214007.txt“ (Zeit in UTC).
pub fn file_name(t: SystemTime) -> String {
    let stamp: String = time_text(t).chars().filter(|c| *c != ':').map(|c| if c == ' ' { '-' } else { c }).collect();
    format!("VolMix-Bugreport-{stamp}.txt")
}

/// Der ganze Bericht. `sections`: Überschrift und Text, z. B. („Mixer“, …).
pub fn build(about: &About, created: SystemTime, sections: &[(&str, String)], log: &[String]) -> String {
    let build = match about.commit {
        Some(c) if !c.is_empty() => format!(" (test version {c})"),
        _ => String::new(),
    };
    let mut out = format!(
        "VolMix bug report\n=================\nCreated: {} UTC\nVolMix: {}{build}\nmacOS: {} ({})\n\n\
         This file lists the settings of VolMix, the apps it changes and its recent log,\n\
         with the names of these apps and of the plugins you use. Your user folder is\n\
         shown as \"~\", other folders keep their names. Device names and messages that\n\
         plugins write themselves are left out.\n",
        time_text(created),
        about.version,
        about.os,
        about.arch,
    );
    for (title, text) in sections {
        out.push_str(&format!("\n## {title}\n\n{}\n", text.trim_end()));
    }
    let (from_plugins, log): (Vec<&String>, Vec<&String>) = log.iter().partition(|l| from_plugin(l));
    let skip = log.len().saturating_sub(LOG_LINES);
    out.push_str(&format!("\n## Log (last {} lines, UTC)\n\n", log.len() - skip));
    if !from_plugins.is_empty() {
        out.push_str(&format!("(Messages that plugins wrote themselves are left out: {}.)\n\n", from_plugins.len()));
    }
    for line in &log[skip..] {
        out.push_str(line);
        out.push('\n');
    }
    match about.home {
        Some(home) if home.len() > 1 => out.replace(home, "~"),
        _ => out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn names_and_text() {
        let t = UNIX_EPOCH + Duration::from_secs(1_796_593_207);
        assert_eq!(file_name(t), "VolMix-Bugreport-2026-12-06-214007.txt");
        let about = About { version: "0.8.1-snapshot.3", commit: Some("abc1234"), os: "26.6", arch: "aarch64", home: Some("/Users/someone") };
        let log: Vec<String> = (0..LOG_LINES + 3).map(|i| format!("line {i} /Users/someone/x")).collect();
        let r = build(&about, t, &[("Mixer", "apps: 3\n\n".to_string())], &log);
        assert!(r.starts_with("VolMix bug report\n"));
        assert!(r.contains("Created: 2026-12-06 21:40:07 UTC\nVolMix: 0.8.1-snapshot.3 (test version abc1234)\nmacOS: 26.6 (aarch64)\n"));
        assert!(r.contains("\n## Mixer\n\napps: 3\n\n## Log (last 400 lines, UTC)\n\nline 3 ~/x\n"), "{r}");
        assert!(r.ends_with(&format!("line {} ~/x\n", LOG_LINES + 2)));
        assert!(!r.contains("line 2 ") && !r.contains("/Users/someone"));
        // Offizielle Version, ohne Protokoll, ohne Benutzerordner
        let about = About { version: "0.8.0", commit: Some(""), os: "26.6", arch: "aarch64", home: Some("/") };
        let r = build(&about, t, &[], &[]);
        assert!(r.contains("VolMix: 0.8.0\n") && r.ends_with("## Log (last 0 lines, UTC)\n\n"));
        let about = About { commit: None, home: None, ..about };
        assert!(build(&about, t, &[], &[]).contains("VolMix: 0.8.0\n"));
    }

    #[test]
    fn leaves_out_what_plugins_write() {
        use crate::journal::Journal;
        use log::{Level, Log, Record};
        let j = Journal::new(None);
        let say = |target: &str, text: &str| {
            j.log(&Record::builder().level(Level::Warn).target(target).args(format_args!("{text}")).build());
        };
        say("volmix_audio::clap", "clap org.example.gain: saved settings not accepted");
        say(PLUGIN_MESSAGES, "clap org.example.gain says: licensed to Jane Doe <jane@example.com>");
        say("volmix_core::mixer", "Spotify: plugin clap:org.example.gain loaded");
        let log = j.tail(usize::MAX);
        assert_eq!(log.len(), 3);
        assert!(from_plugin(&log[1]) && !from_plugin(&log[0]) && !from_plugin(&log[2]), "{log:?}");
        let about = About { version: "0.8.1", commit: None, os: "26.6", arch: "aarch64", home: None };
        let r = build(&about, UNIX_EPOCH, &[], &log);
        assert!(!r.contains("Jane") && !r.contains("licensed"), "{r}");
        assert!(r.contains("## Log (last 2 lines, UTC)\n\n(Messages that plugins wrote themselves are left out: 1.)\n\n"), "{r}");
        assert!(r.contains("saved settings not accepted") && r.contains("Spotify: plugin clap:org.example.gain loaded"));
        assert!(r.contains("Device names and messages that\nplugins write themselves are left out."));
        // Ein Text, der nur so aussieht, zählt nicht als Meldung eines Plugins.
        assert!(!from_plugin("plugin_says: hello"));
        assert!(!from_plugin("2026-12-07 10:00:00 WARN  audio::clap: plugin_says: hello"));
    }
}
