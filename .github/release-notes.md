## Neu in dieser Version

- **Apps ausblenden:** An jeder App sitzt ein kleines Auge. Ein Klick blendet die App aus. In der Ton-Bubble unter **⋯** → **Ausgeblendete Apps** holst du sie per Klick zurück. Die Lautstärke einer ausgeblendeten App gilt weiter.
- **Finder und Aktivitätsanzeige** stehen jetzt im Eintrag **System**.
- **Gründlich getestet:** Die gesamte Logik wird bei jeder Änderung automatisch geprüft, dazu wöchentlich ein Dauertest und Zufallstests. Jede Version wird vor dem Veröffentlichen probeweise auf einem Mac gestartet.

## So installierst du diese Version

1. Falls VolMix gerade läuft: in der Ton-Bubble auf **⋯** → **VolMix beenden** (oder Rechtsklick auf das Symbol in der Menüleiste).
2. Unten bei **Assets** auf die Datei **VolMix_…_aarch64.dmg** klicken. Sie landet in deinem Ordner „Downloads“.
3. Die Datei doppelklicken. Im Fenster, das aufgeht, **VolMix** auf den Ordner **Programme** ziehen. Fragt der Mac, ob die alte Version ersetzt werden soll: **Ersetzen**. VolMix bitte nicht direkt aus diesem Fenster starten, sondern immer aus „Programme“.
4. Das Fenster schließen und die eingebundene „VolMix“-Datei auswerfen (im Finder in der Seitenleiste auf ⏏ neben „VolMix“ klicken).

### Freigeben (einmal pro neuer Version)

VolMix ist nicht bei Apple registriert. Darum blockiert macOS jede neue Version, bis du sie einmal freigibst.

**Schnellster Weg:** Programm **Terminal** öffnen, diese Zeile einfügen und Enter drücken:

```
pkill -i volmix; xattr -cr /Applications/VolMix.app && codesign --force --deep -s - /Applications/VolMix.app && open /Applications/VolMix.app
```

**Ohne Terminal:** VolMix im Ordner „Programme“ doppelklicken, in der Meldung auf **Fertig** klicken. Dann Apple-Menü → **Systemeinstellungen** → **Datenschutz & Sicherheit**, ganz nach unten scrollen und bei „VolMix wurde blockiert …“ auf **Dennoch öffnen** klicken.

Fragt macOS danach nach **Audioaufnahme**: **Erlauben**. Das ist nötig, damit VolMix die Lautstärke anderer Apps regeln kann. Es wird nichts aufgenommen.

Beim ersten Start trägt sich VolMix als Anmeldeobjekt ein. macOS zeigt dazu eventuell kurz eine Mitteilung. Zu finden ist der Eintrag unter Systemeinstellungen → Allgemein → Anmeldeobjekte.
