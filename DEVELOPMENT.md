# VolMix entwickeln

Hier steht alles, was man zum Bauen, Testen und Veröffentlichen von VolMix braucht.
Was VolMix kann und wie man es installiert, steht im [README](README.md).

## Aufbau

| Ordner | Inhalt |
| --- | --- |
| `volmix-core/` | Die Logik ohne macOS-Anbindung: welche Apps erscheinen, wann umgeleitet wird, Tonberechnung, Speichern. Komplett getestet. |
| `volmix-audio/` | Die Anbindung an macOS (Core Audio Taps, Geräte, App-Symbole) |
| `src-tauri/` | Die Menüleisten-App (Tauri 2) |
| `ui/` | Die Oberfläche (HTML/CSS/JavaScript) |
| `fuzz/` | Zufallstests (Fuzzing) für `volmix-core`, mit eigenem Cargo-Workspace |
| `.github/` | Automatische Abläufe, Dependabot, Codecov und die Texte für Releases |

## Selbst bauen

Benötigt einen Mac mit Rust und der Tauri-Kommandozeile:

```sh
cargo install tauri-cli --version "^2" --locked
cargo tauri build --bundles app
```

## Tests

Die gesamte Logik steckt in `volmix-core` und lässt sich ohne Mac testen. Statt echter
Apps und Audiogeräte nutzt sie dort eine simulierte Umgebung (Feature `testing`).

- **Unit-Tests** prüfen jede Regel einzeln. Sie laufen bei jeder Änderung und müssen
  mindestens 90 % der Codezeilen durchlaufen ([Codecov](https://codecov.io/gh/Namisabot/VolMix)).
- **Starttest:** Jede Änderung wird auf einem Mac gebaut. Die fertige App startet
  dort probeweise und darf im Leerlauf höchstens 20 % Rechenzeit brauchen.
- **Dauertest (Soak):** simuliert lange Betriebszeiten mit vielen zufälligen
  Ereignissen (Apps starten und beenden, Ton, Regler, Gerätewechsel, Fehler) und prüft
  nach jedem Schritt alle Regeln.
- **Zufallstests (Fuzzing):** füttern die Logik mit Millionen zufälliger Eingaben,
  z. B. kaputten Einstellungsdateien oder ungewöhnlichen Tonpuffern. Es gibt fünf
  Prüfziele: `settings_file`, `audio_render`, `device_data`, `app_grouping`,
  `mixer_events`.

```sh
cargo test -p volmix-core --features testing                     # Unit-Tests
SOAK_SECONDS=300 cargo test --release -p volmix-core --features testing \
  --test soak -- --ignored --nocapture                           # Dauertest, 5 Minuten
cd fuzz && cargo +nightly fuzz run mixer_events                   # Zufallstest
```

Der Dauertest gibt am Anfang einen `SOAK_SEED` aus. Mit derselben Zahl
(`SOAK_SEED=… cargo test …`) lässt sich ein Fehler genau wiederholen.

## Automatische Abläufe (GitHub Actions)

| Ablauf | Wann | Was |
| --- | --- | --- |
| `tests.yml` | jede Änderung an `main`, jeder Pull Request | Unit-Tests mit Abdeckung (mindestens 90 %), Ergebnis zu Codecov |
| `build.yml` | jede Änderung an `main`, jeder Pull Request, per Knopf, Tag `v…` | Auf einem Mac bauen, Logik testen, Starttest. Danach je nach Anlass Testversion oder Release veröffentlichen (siehe unten). |
| `long-tests.yml` | montags 00:30 UTC und per Knopf | Zufallstests (Standard 10 Minuten pro Prüfziel) und Dauertest (Standard 20 Minuten). Gefundene Testfälle werden aufgehoben und beim nächsten Mal wiederverwendet. |
| `codeql.yml` | jede Änderung an `main`, jeder Pull Request, montags | Sicherheitsprüfung für Rust, JavaScript und die Abläufe selbst |

Dependabot schlägt jeden Montag gesammelte Updates für die Rust-Bausteine (auch in
`fuzz/`) und für die Abläufe vor. Neue Versionen werden erst nach 7 Tagen
vorgeschlagen.

## Testversion und Releases

- **Testversion:** Nach jeder Änderung an `main` veröffentlicht `build.yml` das
  Pre-Release [`snapshot`](https://github.com/Namisabot/VolMix/releases/tag/snapshot)
  mit der `.dmg`. Es ersetzt jedes Mal das vorige und verdrängt nie die offizielle
  Version („Latest“). Beim Bauen ist dann `VOLMIX_BUILD` gesetzt, sodass die App im
  ⋯-Menü „Testversion“ und den Stand anzeigt. Der Text steht in
  `.github/snapshot-notes.md`.
- **Nummer der Testversion:** `<Version>-snapshot.<Lauf>`, z. B. `0.6.0-snapshot.57`.
  Ist die Version aus `tauri.conf.json` schon offiziell erschienen, nimmt die
  Testversion die nächste (`0.6.1-snapshot.58`). So ordnet die automatische
  Aktualisierung jede Testversion zwischen den offiziellen Versionen richtig ein.
- **Neue Version veröffentlichen:**
  1. Versionsnummer erhöhen in `src-tauri/tauri.conf.json` und in den
     `Cargo.toml` von `volmix-core`, `volmix-audio` und `src-tauri`
     (danach `cargo update -w` und in `fuzz/` `cargo update -p volmix-core`).
  2. In `.github/release-notes.md` den Abschnitt „Neu in dieser Version“ anpassen.
  3. Unter Actions → „VolMix bauen“ → „Run workflow“ starten. Das Release heißt
     `v<Version>` und wird als „Latest“ markiert. Gibt es es schon, wird nur die
     `.dmg` ersetzt.

## Automatische Updates

VolMix nutzt [tauri-plugin-updater](https://v2.tauri.app/plugin/updater/). Die Regeln
(welche Version, wann suchen, wann neu starten) stehen in `volmix-core/src/update.rs`,
Laden und Installieren in `src-tauri/src/update.rs`.

- **Signatur:** Jedes Update ist mit einem privaten Schlüssel signiert. Der öffentliche
  Schlüssel steht in `src-tauri/tauri.conf.json` (`plugins.updater.pubkey`), der
  private nur im Secret `TAURI_SIGNING_PRIVATE_KEY` (ohne Passwort) der GitHub-Umgebung
  `release`. Diese Umgebung dürfen nur `main` und Tags `v*` nutzen; Pull Requests
  bauen ohne Schlüssel. Mit
  `requireSignedVersion` muss die signierte Versionsnummer zur angekündigten passen,
  damit niemand eine alte Version als neue ausgeben kann.
- **Dateien:** `build.yml` legt an jedes Release und an die Testversion
  `VolMix_aarch64.app.tar.gz` (das Update) und `latest.json` (Version, Adresse,
  Signatur). Fehlt das Secret, entsteht nur die `.dmg` (mit Warnung im Ablauf).
- **Kanäle:** Offizielle Versionen kommen aus
  `releases/latest/download/latest.json`, Testversionen aus
  `releases/download/snapshot/latest.json`. Mit „Auch Testversionen“ fragt die App
  beide und nimmt die neuere.
- **Schlüssel verloren:** neues Schlüsselpaar erzeugen, öffentlichen Schlüssel in
  `tauri.conf.json` und privaten ins Secret eintragen. Bereits installierte Versionen
  müssen dann einmal von Hand aktualisiert werden.
