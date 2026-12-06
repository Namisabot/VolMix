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
  Ton abspielt. Apps, die gerade Ton abspielen, stehen beim Öffnen oben. Die Liste
  klappt der kleine Pfeil unten in „Ton“ auf und zu.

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

## Darstellung anpassen

- **Ein- und ausklappen:** Der kleine Pfeil unten in der Ton-Bubble zeigt die App-Liste
  (Pfeil nach unten) oder blendet sie aus (Pfeil nach oben). Anfangs ist sie
  eingeklappt, sodass VolMix wie der Lautstärkeregler von macOS nur „Ton“ zeigt.
  VolMix merkt sich, wie du es zuletzt eingestellt hast.
- **Größe und Abstand:** In der Ton-Bubble auf **⋯** klicken. Unter „Darstellung“
  stellt **Größe** die Bubbles kleiner oder größer (70 bis 120 %) und **Abstand** den
  Platz zwischen ihnen.
- **Farbe:** Ebenfalls unter „Darstellung“ öffnet **Farbe wählen…** einen Farbkreis.
  Die Regler zeigen die Farbe sofort, **OK** übernimmt sie. **Standard** holt das
  Lavendel zurück.

## Automatische Updates

Ab Version 0.6.0 sucht VolMix selbst nach neuen Versionen: eine Minute nach dem Start
und danach alle 6 Stunden. Jedes Update ist signiert, und VolMix installiert nur
Updates mit gültiger Signatur. Einstellen lässt sich das im ⋯-Menü unter
„Aktualisierung“:

- **Automatisch aktualisieren** (Standard: an): sucht und lädt neue Versionen von
  selbst. Ist es aus, sucht VolMix nur, wenn du auf **Jetzt suchen** klickst.
- **Sofort installieren** (erscheint nur bei automatischer Aktualisierung, Standard:
  aus): Ist es an, installiert VolMix ein Update gleich und startet neu, sobald das
  Fenster zu ist und keine leiser gestellte App gerade Ton abspielt. Ist es aus, lädt
  VolMix das Update nur und fragt oben in der Bubble, ob es installiert werden soll.
- **Auch Testversionen** (Standard: aus): bekommt zusätzlich die
  [Testversionen](https://github.com/Namisabot/VolMix/releases/tag/snapshot), die nach
  jeder Änderung entstehen.

## So funktioniert es (kurz)

Steht eine App auf 100 % und ist nicht stumm, fasst VolMix sie gar nicht an.
Sobald du eine App leiser oder stumm stellst, leitet VolMix den Ton genau dieser App
über sich um, rechnet die Lautstärke herunter und gibt ihn auf deinem aktuellen
Ausgabegerät aus. Stellst du sie zurück auf 100 %, wird die Umleitung wieder entfernt.

Gespeicherte Lautstärken liegen in
`~/Library/Application Support/VolMix/volumes.json`, ausgeblendete Apps in
`hidden.json`, die Darstellung in `view.json`, die Update-Einstellungen in
`update.json` und weitere Einstellungen in `settings.json` daneben. Der Autostart nutzt die Anmeldeobjekte von macOS
(Systemeinstellungen → Allgemein → Anmeldeobjekte).

## Installieren

Jede Version erscheint unter
[Releases](https://github.com/Namisabot/VolMix/releases/latest) als `.dmg`-Datei,
zusammen mit einer ausführlichen Anleitung zum Installieren. Kurz gesagt:

1. Die `.dmg`-Datei laden, öffnen und **VolMix** auf **Programme** ziehen
   (eine ältere Version ersetzen).
2. Programm **Terminal** öffnen, diese Zeile einfügen und Enter drücken:

   ```
   pkill -i volmix; xattr -cr /Applications/VolMix.app && codesign --force --deep -s - /Applications/VolMix.app && open /Applications/VolMix.app
   ```

VolMix ist nicht bei Apple registriert. Darum blockiert macOS jede neue Version, bis
sie einmal freigegeben ist. Die Zeile erledigt das: Sie beendet ein laufendes VolMix,
entfernt die Download-Markierung, versieht die App mit einer Signatur nur für diesen
Mac und startet sie. Das ist nach jeder neuen Version einmal nötig. Ein Weg ohne
Terminal steht in der Anleitung beim Release.

Wer den neuesten Stand ausprobieren will: Nach jeder Änderung erscheint automatisch eine
[Testversion](https://github.com/Namisabot/VolMix/releases/tag/snapshot) (als
„Pre-release“ markiert). Sie wird bei jeder Änderung ersetzt und zeigt im ⋯-Menü
„Testversion“ und den Stand an. Mit dem Schalter **Auch Testversionen** kommen sie
automatisch.

## Entwickeln

Aufbau, Bauen, Tests und Veröffentlichen von Versionen stehen in
[DEVELOPMENT.md](DEVELOPMENT.md).
