//! Audio-Prozesse zu Apps zusammenfassen (z. B. alle Chrome-Helper zu „Chrome“).

use std::collections::{BTreeMap, HashSet};

/// Schlüssel des Sammel-Eintrags „System“ (Systemtöne, loginwindow, Hintergrunddienste …).
pub const SYSTEM_KEY: &str = "system";

/// Ein Prozess, den Core Audio als Ton-Quelle kennt.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcInfo {
    pub object_id: u32,
    pub pid: i32,
    pub bundle_id: String,
    pub running_output: bool,
}

/// Was macOS über die App hinter einer PID weiß.
#[derive(Debug, Clone, PartialEq)]
pub struct AppMeta {
    pub bundle_id: Option<String>,
    /// Normale App mit Dock-Symbol (keine Menüleisten-App, kein Hintergrunddienst).
    pub regular: bool,
}

/// Eine App mit all ihren Audio-Prozessen.
#[derive(Debug, Clone, PartialEq)]
pub struct AppGroup {
    /// Stabiler Schlüssel zum Speichern (Bundle-ID der Haupt-App, sonst `pid:<PID>`).
    pub key: String,
    pub main_pid: i32,
    /// Core-Audio-Objekte der Prozesse, sortiert. Leer: App hat (noch) keinen Ton-Prozess.
    pub objects: Vec<u32>,
    pub running_output: bool,
}

/// Was die Gruppierung über das System wissen muss.
pub trait ProcEnv {
    /// „Verantwortliche“ App eines Prozesses (z. B. Chrome für einen Chrome-Helper).
    /// 0 oder negativ heißt: unbekannt.
    fn responsible_pid(&self, pid: i32) -> i32;
    /// Infos zur App hinter einer PID; `None`, wenn es keine App ist.
    fn app_meta(&self, pid: i32) -> Option<AppMeta>;
    /// Der Prozess, der diesen gestartet hat. 0 oder negativ heißt: unbekannt.
    fn parent_pid(&self, pid: i32) -> i32;
}

/// VolMix selbst: taucht nie in der Liste auf.
#[derive(Debug, Clone, Copy)]
pub struct Own<'a> {
    pub pid: i32,
    pub bundle_id: &'a str,
}

/// Prozesse, die gar nicht auftauchen sollen (der Audio-Dienst von macOS selbst).
pub fn is_ignored(bundle_id: &str) -> bool {
    bundle_id.starts_with("com.apple.audio.")
}

/// Apple-Apps mit Dock-Symbol, die trotzdem unter „System“ stehen (Wunsch von Nutzerseite).
pub const SYSTEM_APPS: &[&str] = &["com.apple.finder", "com.apple.ActivityMonitor", "com.apple.systempreferences"];

fn is_system_app(bundle_id: &str) -> bool {
    SYSTEM_APPS.contains(&bundle_id)
}

/// So weit wird höchstens nach oben gesucht, wer einen Prozess gestartet hat.
const MAX_ANCESTORS: usize = 32;

/// Eine geöffnete App, die selbst aus der App `main_pid` heraus gestartet wurde und zu
/// der der Ton-Prozess `pid` gehört: der Prozess selbst, einer seiner Vorfahren oder ein
/// anderes Kind eines Vorfahren, der nächste zuerst. `apps`: (PID, Eltern-PID).
///
/// Beispiel: Ein Spiele-Launcher startet ein Skript, das zwei Prozesse startet: das Fenster
/// des Spiels (eigene App mit Dock-Symbol) und den Prozess, der den Ton ausgibt. macOS
/// rechnet beide dem Launcher zu, der Ton gehört aber zum Spiel.
fn launched_app(pid: i32, main_pid: i32, apps: &[(i32, i32)], env: &impl ProcEnv) -> Option<i32> {
    let mut cur = pid;
    let mut chain = Vec::new();
    while chain.len() < MAX_ANCESTORS && cur > 1 && cur != main_pid && !chain.contains(&cur) {
        chain.push(cur);
        cur = env.parent_pid(cur);
    }
    chain.into_iter().find_map(|c| {
        apps.iter()
            .find(|&&(app, parent)| app == c || (c != pid && parent == c))
            .map(|&(app, _)| app)
    })
}

/// `apps`: die geöffneten normalen Apps (Bundle-ID, PID), wie [`regular_keys`] sie bekommt.
pub fn group_by_app(procs: &[ProcInfo], apps: &[(Option<String>, i32)], env: &impl ProcEnv, own: Own) -> Vec<AppGroup> {
    // Geöffnete Apps mit ihrem Eltern-Prozess, nur einmal pro Durchgang abgefragt.
    let apps: Vec<(i32, i32)> = apps
        .iter()
        .filter(|(_, pid)| *pid > 1 && *pid != own.pid)
        .map(|&(_, pid)| (pid, env.parent_pid(pid)))
        .collect();
    let mut map: BTreeMap<String, AppGroup> = BTreeMap::new();
    for p in procs {
        if p.pid == own.pid || is_ignored(&p.bundle_id) {
            continue;
        }
        let r = env.responsible_pid(p.pid);
        let mut main_pid = if r > 0 { r } else { p.pid };
        // VolMix' eigene Prozesse bleiben bei VolMix.
        if main_pid != p.pid && main_pid != own.pid {
            let candidates: Vec<(i32, i32)> = apps.iter().copied().filter(|&(app, _)| app != main_pid).collect();
            if let Some(app) = launched_app(p.pid, main_pid, &candidates, env) {
                main_pid = app;
            }
        }
        let meta = env.app_meta(main_pid);
        let bundle = meta
            .as_ref()
            .and_then(|m| m.bundle_id.clone())
            .or_else(|| (!p.bundle_id.is_empty()).then(|| p.bundle_id.clone()));

        // VolMix selbst (auch eine zweite Kopie und seine Web-Prozesse) macht keinen Ton.
        if main_pid == own.pid || bundle.as_deref() == Some(own.bundle_id) || p.bundle_id == own.bundle_id {
            continue;
        }

        // Zu "System" zählt alles, was keine eigene App ist (z. B. systemsoundserverd),
        // und Apple-Dienste ohne Dock-Symbol (z. B. loginwindow). Menüleisten-Apps
        // anderer Hersteller bleiben eigene Einträge.
        let is_system = match &meta {
            None => true,
            Some(m) => !m.regular && bundle.as_deref().is_none_or(|b| b.starts_with("com.apple.")),
        } || bundle.as_deref().is_some_and(is_system_app);
        let key = if is_system { SYSTEM_KEY.to_string() } else { bundle.unwrap_or_else(|| format!("pid:{main_pid}")) };

        let g = map.entry(key.clone()).or_insert_with(|| AppGroup {
            key,
            main_pid,
            objects: Vec::new(),
            running_output: false,
        });
        g.objects.push(p.object_id);
        g.running_output |= p.running_output;
    }
    for g in map.values_mut() {
        g.objects.sort_unstable();
        g.objects.dedup();
    }
    map.into_values().collect()
}

/// Geöffnete normale Apps als (Schlüssel, PID). Der Schlüssel passt zu `group_by_app`;
/// Apps aus [`SYSTEM_APPS`] zählen zu „System“.
pub fn regular_keys(apps: &[(Option<String>, i32)], own: Own) -> Vec<(String, i32)> {
    let mut seen = HashSet::new();
    apps.iter()
        .filter(|(bundle, pid)| *pid > 0 && *pid != own.pid && bundle.as_deref() != Some(SYSTEM_KEY))
        .map(|(bundle, pid)| match bundle.as_deref() {
            Some(b) if is_system_app(b) => (SYSTEM_KEY.to_string(), *pid),
            Some(b) => (b.to_string(), *pid),
            None => (format!("pid:{pid}"), *pid),
        })
        .filter(|(key, _)| key != own.bundle_id && seen.insert(key.clone()))
        .collect()
}

/// Ergänzt geöffnete Apps, die (noch) keinen Ton-Prozess haben.
pub fn with_regular_apps(mut groups: Vec<AppGroup>, regular: &[(String, i32)]) -> Vec<AppGroup> {
    let mut known: HashSet<String> = groups.iter().map(|g| g.key.clone()).collect();
    for (key, pid) in regular {
        if known.insert(key.clone()) {
            groups.push(AppGroup { key: key.clone(), main_pid: *pid, objects: Vec::new(), running_output: false });
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Env {
        responsible: HashMap<i32, i32>,
        meta: HashMap<i32, AppMeta>,
        parent: HashMap<i32, i32>,
    }

    impl ProcEnv for Env {
        fn responsible_pid(&self, pid: i32) -> i32 {
            self.responsible.get(&pid).copied().unwrap_or(-1)
        }
        fn app_meta(&self, pid: i32) -> Option<AppMeta> {
            self.meta.get(&pid).cloned()
        }
        fn parent_pid(&self, pid: i32) -> i32 {
            self.parent.get(&pid).copied().unwrap_or(1)
        }
    }

    fn app(bundle: &str, regular: bool) -> AppMeta {
        AppMeta { bundle_id: Some(bundle.to_string()), regular }
    }

    fn proc(object_id: u32, pid: i32, bundle: &str, playing: bool) -> ProcInfo {
        ProcInfo { object_id, pid, bundle_id: bundle.to_string(), running_output: playing }
    }

    const OWN: Own = Own { pid: 99, bundle_id: "com.namisabot.volmix" };

    #[test]
    fn helpers_are_grouped_under_their_app() {
        let mut env = Env::default();
        env.meta.insert(10, app("com.google.Chrome", true));
        env.responsible.insert(11, 10);
        env.responsible.insert(12, 10);
        let groups = group_by_app(
            &[proc(5, 11, "com.google.Chrome.helper", false), proc(3, 12, "com.google.Chrome.helper", true)],
            &[],
            &env,
            OWN,
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].key, "com.google.Chrome");
        assert_eq!(groups[0].main_pid, 10);
        assert_eq!(groups[0].objects, vec![3, 5]);
        assert!(groups[0].running_output);
    }

    #[test]
    fn system_processes_are_collected() {
        let mut env = Env::default();
        env.meta.insert(20, app("com.apple.loginwindow", false));
        env.meta.insert(30, app("com.example.menubar", false));
        env.meta.insert(40, app("com.apple.Music", true));
        let groups = group_by_app(
            &[
                proc(1, 20, "com.apple.loginwindow", false),
                proc(2, 25, "com.apple.systemsoundserverd", true), // keine App
                proc(3, 30, "com.example.menubar", false),
                proc(4, 40, "com.apple.Music", false),
                proc(5, 50, "com.apple.audio.coreaudiod", true), // ignoriert
            ],
            &[],
            &env,
            OWN,
        );
        let keys: Vec<&str> = groups.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, ["com.apple.Music", "com.example.menubar", SYSTEM_KEY]);
        let sys = groups.iter().find(|g| g.key == SYSTEM_KEY).unwrap();
        assert_eq!(sys.objects, vec![1, 2]);
        assert!(sys.running_output);
    }

    #[test]
    fn own_app_never_appears() {
        let mut env = Env::default();
        env.meta.insert(99, app(OWN.bundle_id, false));
        env.meta.insert(98, app(OWN.bundle_id, false)); // ältere Kopie
        env.responsible.insert(97, 99); // eigener Web-Prozess
        let groups = group_by_app(
            &[
                proc(1, 99, "", true),
                proc(2, 98, OWN.bundle_id, true),
                proc(3, 97, "com.apple.WebKit.WebContent", true),
                proc(4, 96, OWN.bundle_id, true), // Bundle-ID nur vom Prozess bekannt
            ],
            &[],
            &env,
            OWN,
        );
        assert!(groups.is_empty(), "{groups:?}");
    }

    #[test]
    fn apps_without_bundle_use_pid_and_process_bundle() {
        let mut env = Env::default();
        env.meta.insert(60, AppMeta { bundle_id: None, regular: true });
        env.meta.insert(70, AppMeta { bundle_id: None, regular: true });
        let groups = group_by_app(&[proc(1, 60, "", false), proc(2, 70, "org.example.tool", false)], &[], &env, OWN);
        let keys: Vec<&str> = groups.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, ["org.example.tool", "pid:60"]);
    }

    #[test]
    fn sound_of_an_app_started_by_a_launcher_goes_to_that_app() {
        // Spiele-Launcher (10) → Skript (11) → Fenster des Spiels (12, eigene App) und
        // Ton-Prozess (13) mit Kind (14). macOS rechnet alle dem Launcher zu.
        let mut env = Env::default();
        env.meta.insert(10, app("com.example.launcher", true));
        env.meta.insert(12, app("com.example.launcher.game.Racing", true));
        for pid in [11, 12, 13, 14, 15] {
            env.responsible.insert(pid, 10);
        }
        env.parent.insert(11, 10);
        env.parent.insert(12, 11);
        env.parent.insert(13, 11);
        env.parent.insert(14, 13);
        env.parent.insert(15, 10); // eigener Helfer des Launchers
        let apps = [
            (Some("com.example.launcher".to_string()), 10),
            (Some("com.example.launcher.game.Racing".to_string()), 12),
            (Some("org.example.other".to_string()), 30),
        ];
        let groups = group_by_app(
            &[proc(1, 14, "", true), proc(2, 15, "com.example.launcher.helper", false), proc(3, 12, "", false)],
            &apps,
            &env,
            OWN,
        );
        let keys: Vec<(&str, i32, Vec<u32>)> =
            groups.iter().map(|g| (g.key.as_str(), g.main_pid, g.objects.clone())).collect();
        assert_eq!(
            keys,
            [("com.example.launcher", 10, vec![2]), ("com.example.launcher.game.Racing", 12, vec![1, 3])]
        );
        assert!(groups[1].running_output);
    }

    #[test]
    fn helpers_stay_with_their_app_when_other_apps_run() {
        let mut env = Env::default();
        env.meta.insert(10, app("com.google.Chrome", true));
        env.meta.insert(20, app("com.hnc.Discord", true));
        env.responsible.insert(11, 10);
        env.responsible.insert(97, OWN.pid);
        env.parent.insert(11, 10);
        env.parent.insert(97, 20); // passt nie so, VolMix bleibt trotzdem draußen
        let apps = [(Some("com.google.Chrome".to_string()), 10), (Some("com.hnc.Discord".to_string()), 20)];
        let groups = group_by_app(&[proc(1, 11, "", true), proc(2, 97, "", true)], &apps, &env, OWN);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].key, "com.google.Chrome");
        assert_eq!(groups[0].objects, vec![1]);
    }

    #[test]
    fn broken_parent_chains_end() {
        let mut env = Env::default();
        env.meta.insert(10, app("a.b", true));
        env.responsible.insert(11, 10);
        env.parent.insert(11, 12);
        env.parent.insert(12, 11); // Kreis
        let groups = group_by_app(&[proc(1, 11, "", false)], &[(Some("a.b".into()), 10)], &env, OWN);
        assert_eq!(groups[0].key, "a.b");
    }

    #[test]
    fn duplicate_objects_are_removed() {
        let mut env = Env::default();
        env.meta.insert(10, app("a.b", true));
        let groups = group_by_app(&[proc(4, 10, "a.b", false), proc(4, 10, "a.b", false)], &[], &env, OWN);
        assert_eq!(groups[0].objects, vec![4]);
    }

    #[test]
    fn finder_activity_monitor_and_system_settings_count_as_system() {
        let mut env = Env::default();
        env.meta.insert(5, app("com.apple.finder", true));
        env.meta.insert(6, app("com.apple.ActivityMonitor", true));
        env.meta.insert(9, app("com.apple.systempreferences", true));
        env.responsible.insert(7, 5); // Quick-Look-Vorschau im Finder
        let groups = group_by_app(
            &[proc(1, 7, "com.apple.quicklook", true), proc(2, 6, "", false), proc(3, 9, "com.apple.systempreferences", false)],
            &[],
            &env,
            OWN,
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].key, SYSTEM_KEY);
        assert_eq!(groups[0].objects, vec![1, 2, 3]);

        let regular = regular_keys(
            &[
                (Some("com.apple.finder".into()), 5),
                (Some("com.apple.ActivityMonitor".into()), 6),
                (Some("com.apple.systempreferences".into()), 9),
                (Some("x.y".into()), 8),
            ],
            OWN,
        );
        assert_eq!(regular, vec![(SYSTEM_KEY.to_string(), 5), ("x.y".to_string(), 8)]);
    }

    #[test]
    fn regular_apps_are_added_once() {
        let regular = regular_keys(
            &[
                (Some("com.hnc.Discord".into()), 10),
                (Some("com.hnc.Discord".into()), 11), // zweite Instanz
                (Some(OWN.bundle_id.into()), 12),
                (Some("x.y".into()), OWN.pid),
                (None, 13),
                (Some("bad".into()), 0),
                (Some(SYSTEM_KEY.into()), 14),
            ],
            OWN,
        );
        assert_eq!(regular, vec![("com.hnc.Discord".to_string(), 10), ("pid:13".to_string(), 13)]);

        let groups = vec![AppGroup { key: "com.hnc.Discord".into(), main_pid: 10, objects: vec![1], running_output: true }];
        let all = with_regular_apps(groups, &regular);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].objects, vec![1]);
        assert_eq!(all[1].key, "pid:13");
        assert!(all[1].objects.is_empty());
    }
}
