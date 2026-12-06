# VolMix

VolMix regelt auf dem Mac die Lautstärke jeder App einzeln und kann jede App
stumm schalten. Die App lebt in der Menüleiste: Ein Klick auf das Symbol öffnet
schwebende Glas-Bubbles im Stil von macOS Tahoe:

- **Ton:** Gesamtlautstärke, Stumm-Knopf und Auswahl des Ausgabegeräts
  (z. B. Lautsprecher, Kopfhörer, Bildschirm)
- **System:** Systemtöne, Hinweise und andere macOS-Dienste in einem Eintrag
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

## So funktioniert es (kurz)

Steht eine App auf 100 % und ist nicht stumm, fasst VolMix sie gar nicht an.
Sobald du eine App leiser oder stumm stellst, leitet VolMix den Ton genau dieser App
über sich um, rechnet die Lautstärke herunter und gibt ihn auf deinem aktuellen
Ausgabegerät aus. Stellst du sie zurück auf 100 %, wird die Umleitung wieder entfernt.

Gespeicherte Lautstärken liegen in
`~/Library/Application Support/VolMix/volumes.json`, weitere Einstellungen in
`settings.json` daneben. Der Autostart nutzt die Anmeldeobjekte von macOS
(Systemeinstellungen → Allgemein → Anmeldeobjekte).

## Aufbau

| Ordner | Inhalt |
| --- | --- |
| `volmix-audio/` | Audio-Kern in Rust (Core Audio Taps, Lautstärke, Speichern) |
| `src-tauri/` | Die Menüleisten-App (Tauri 2) |
| `ui/` | Die Oberfläche (HTML/CSS/JavaScript) |

## Installieren

Jede Version erscheint unter
[Releases](https://github.com/Namisabot/VolMix/releases/latest) als `.dmg`-Datei,
zusammen mit einer kurzen Anleitung zum Installieren.

## Selbst bauen (optional)

Benötigt Rust und die Tauri-Kommandozeile:

```sh
cargo install tauri-cli --version "^2" --locked
cargo tauri build --bundles app
```
