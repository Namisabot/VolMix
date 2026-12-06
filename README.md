# VolMix

[![Tests](https://github.com/Namisabot/VolMix/actions/workflows/tests.yml/badge.svg?branch=main)](https://github.com/Namisabot/VolMix/actions/workflows/tests.yml)
[![Bauen](https://github.com/Namisabot/VolMix/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/Namisabot/VolMix/actions/workflows/build.yml)
[![codecov](https://codecov.io/gh/Namisabot/VolMix/graph/badge.svg)](https://codecov.io/gh/Namisabot/VolMix)

VolMix regelt auf dem Mac die Lautstärke jeder App einzeln und kann jede App
stumm schalten. Die App lebt in der Menüleiste: Ein Klick auf das Symbol öffnet
schwebende Glas-Bubbles im Stil von macOS Tahoe:

- **Ton:** Gesamtlautstärke, Stumm-Knopf und Auswahl des Ausgabegeräts
  (z. B. Lautsprecher, Kopfhörer, Bildschirm)
- **System:** Systemtöne, Hinweise, Finder, Aktivitätsanzeige und andere
  macOS-Dienste in einem Eintrag
- **Apps:** jede geöffnete App mit eigenem Regler und Stumm-Knopf, auch bevor sie
  Ton abspielt. Apps, die gerade Ton abspielen, stehen beim Öffnen oben.

Die Einstellungen werden pro App gespeichert und automatisch angewendet, sobald die
App Ton ausgibt, auch nach einem Neustart. Über den ⋯-Knopf in der Ton-Bubble lässt
sich einstellen, ob VolMix beim Anmelden startet (Standard: an), und VolMix beenden
(auch per Rechtsklick auf das Symbol).

Es läuft immer nur ein VolMix: Beim Start wird eine ältere Kopie beendet, die noch
läuft. Verschwindet die App-Datei (z. B. ein ausgeworfenes Disk-Image), beendet sich
VolMix von selbst. Klappt das Regeln einer App einmal nicht, versucht VolMix es mit
wachsenden Pausen erneut, damit der Mac nicht belastet wird.

- Voraussetzung: macOS 14.2 oder neuer (entwickelt für macOS 26 Tahoe, Apple Silicon)
- Kein Zusatztreiber nötig: VolMix nutzt die „Core Audio Process Taps“ von Apple.
- Beim ersten Regeln fragt macOS einmal nach der Erlaubnis für „Audioaufnahme“.
  Die ist nötig, damit VolMix den Ton einer App leiser machen kann. Es wird nichts
  aufgenommen oder gespeichert.

## Apps aus- und einblenden

Apps, die du nicht regeln willst, lassen sich aus der Liste ausblenden:

- **Ausblenden:** In der Bubble der App auf das kleine durchgestrichene Auge neben
  der Prozentzahl klicken. Die App verschwindet sofort aus der Liste.
- **Wieder einblenden:** In der Ton-Bubble auf **⋯** klicken. Unter
  „Ausgeblendete Apps“ stehen alle ausgeblendeten Apps, auch solche, die gerade nicht
  laufen. Ein Klick auf eine App holt sie zurück in die Liste.

Eine ausgeblendete App behält ihre Lautstärke und ihre Stummschaltung. VolMix merkt
sich die Auswahl auch nach einem Neustart. Auch „System“ lässt sich ausblenden.

## So funktioniert es (kurz)

Steht eine App auf 100 % und ist nicht stumm, fasst VolMix sie gar nicht an.
Sobald du eine App leiser oder stumm stellst, leitet VolMix den Ton genau dieser App
über sich um, rechnet die Lautstärke herunter und gibt ihn auf deinem aktuellen
Ausgabegerät aus. Stellst du sie zurück auf 100 %, wird die Umleitung wieder entfernt.

Gespeicherte Lautstärken liegen in
`~/Library/Application Support/VolMix/volumes.json`, ausgeblendete Apps in
`hidden.json` und weitere Einstellungen in `settings.json` daneben. Der Autostart nutzt die Anmeldeobjekte von macOS
(Systemeinstellungen → Allgemein → Anmeldeobjekte).

## Aufbau

| Ordner | Inhalt |
| --- | --- |
| `volmix-core/` | Die Logik ohne macOS-Anbindung: welche Apps erscheinen, wann umgeleitet wird, Tonberechnung, Speichern. Komplett getestet. |
| `volmix-audio/` | Die Anbindung an macOS (Core Audio Taps, Geräte, App-Symbole) |
| `src-tauri/` | Die Menüleisten-App (Tauri 2) |
| `ui/` | Die Oberfläche (HTML/CSS/JavaScript) |
| `fuzz/` | Zufallstests (Fuzzing) für `volmix-core` |

## Tests

Die gesamte Logik steckt in `volmix-core` und lässt sich ohne Mac testen. Statt echter
Apps und Audiogeräte nutzt sie dort eine simulierte Umgebung.

- **Unit-Tests** prüfen jede Regel einzeln. Sie laufen bei jeder Änderung und müssen
  mindestens 90 % der Codezeilen durchlaufen ([Codecov](https://codecov.io/gh/Namisabot/VolMix)).
- **Starttest:** Jede Änderung wird auf einem Mac gebaut. Die fertige App startet
  dort probeweise und darf im Leerlauf kaum Rechenzeit brauchen.
- **Dauertest (Soak):** simuliert lange Betriebszeiten mit vielen zufälligen
  Ereignissen (Apps starten und beenden, Ton, Regler, Gerätewechsel, Fehler) und prüft
  nach jedem Schritt alle Regeln.
- **Zufallstests (Fuzzing):** füttern die Logik mit Millionen zufälliger Eingaben,
  z. B. kaputten Einstellungsdateien oder ungewöhnlichen Tonpuffern.

Dauer- und Zufallstests laufen einmal pro Woche und lassen sich unter Actions →
„Lange Tests“ → „Run workflow“ jederzeit starten. Zusätzlich prüft CodeQL den Code
auf Sicherheitslücken, und Dependabot schlägt wöchentlich Updates der Bausteine vor.

```sh
cargo test -p volmix-core --features testing                     # Unit-Tests
SOAK_SECONDS=300 cargo test --release -p volmix-core --features testing \
  --test soak -- --ignored --nocapture                           # Dauertest, 5 Minuten
cd fuzz && cargo +nightly fuzz run mixer_events                   # Zufallstest
```

## Installieren

Jede Version erscheint unter
[Releases](https://github.com/Namisabot/VolMix/releases/latest) als `.dmg`-Datei,
zusammen mit einer kurzen Anleitung zum Installieren.

Wer den neuesten Stand ausprobieren will: Nach jeder Änderung erscheint automatisch eine
[Testversion](https://github.com/Namisabot/VolMix/releases/tag/snapshot) (als
„Pre-release“ markiert). Sie wird bei jeder Änderung ersetzt und zeigt im ⋯-Menü
„Testversion“ und den Stand an.

## Selbst bauen (optional)

Benötigt Rust und die Tauri-Kommandozeile:

```sh
cargo install tauri-cli --version "^2" --locked
cargo tauri build --bundles app
```
