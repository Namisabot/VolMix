# VolMix

VolMix regelt auf dem Mac die Lautstärke jeder App einzeln und kann jede App
stumm schalten. Die App lebt in der Menüleiste: Ein Klick auf das Symbol öffnet
schwebende Glas-Bubbles im Stil von macOS Tahoe:

- **Ton:** Gesamtlautstärke, Stumm-Knopf und Auswahl des Ausgabegeräts
  (z. B. Lautsprecher, Kopfhörer, Bildschirm)
- **System:** Systemtöne, Hinweise und andere macOS-Dienste in einem Eintrag
- **Apps:** jede App, die Ton abspielt, mit eigenem Regler und Stumm-Knopf

Die Einstellungen werden pro App gespeichert und beim nächsten Start der App
automatisch wieder angewendet. Über den ⋯-Knopf in der Ton-Bubble (oder per
Rechtsklick auf das Symbol) lässt sich VolMix beenden.

- Voraussetzung: macOS 14.2 oder neuer (entwickelt für macOS 26 Tahoe, Apple Silicon)
- Kein Zusatztreiber nötig: VolMix nutzt die „Core Audio Process Taps“ von Apple.
- Beim ersten Regeln fragt macOS einmal nach der Erlaubnis für „Audioaufnahme“.
  Die ist nötig, damit VolMix den Ton einer App leiser machen kann. Es wird nichts
  aufgenommen oder gespeichert.

## So funktioniert es (kurz)

Steht eine App auf 100 % und ist nicht stumm, fasst VolMix sie gar nicht an.
Sobald du eine App leiser oder stumm stellst, leitet VolMix den Ton genau dieser App
über sich um, rechnet die Lautstärke herunter und gibt ihn auf deinem aktuellen
Ausgabegerät aus. Stellst du sie zurück auf 100 %, wird die Umleitung wieder entfernt.

Gespeicherte Lautstärken liegen in
`~/Library/Application Support/VolMix/volumes.json`.

## Aufbau

| Ordner | Inhalt |
| --- | --- |
| `volmix-audio/` | Audio-Kern in Rust (Core Audio Taps, Lautstärke, Speichern) |
| `src-tauri/` | Die Menüleisten-App (Tauri 2) |
| `ui/` | Die Oberfläche (HTML/CSS/JavaScript) |

## Neue Version installieren

Jede neue Version erscheint unter
[Releases](https://github.com/Namisabot/VolMix/releases/latest) als `.dmg`-Datei,
zusammen mit einer kurzen Anleitung zum Installieren.

## Selbst bauen (optional)

Benötigt Rust und die Tauri-Kommandozeile:

```sh
cargo install tauri-cli --version "^2" --locked
cargo tauri build --bundles app
```
