## Neu in dieser Version

- **Alle geöffneten Apps** stehen jetzt mit Regler in der Liste, auch bevor sie Ton abspielen. Deine Einstellung greift, sobald die App Ton ausgibt.
- **Startet beim Anmelden** automatisch. Ausschalten: in der Ton-Bubble auf **⋯** → **Beim Anmelden starten**.
- **Nur noch ein VolMix:** Eine ältere Kopie, die noch läuft, wird beim Start beendet. VolMix taucht nicht mehr selbst in der Liste auf.
- **Robuster:** Klappt das Regeln einer App nicht, versucht VolMix es nur noch mit Pausen erneut, statt den Mac zu belasten. Verschwindet die App-Datei (z. B. ausgeworfenes Disk-Image), beendet sich VolMix von selbst.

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
