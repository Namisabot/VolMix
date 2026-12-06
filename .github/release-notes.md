## Neu in dieser Version

- **Einklappen:** Ein kleiner Pfeil unten in der Ton-Bubble klappt die App-Liste auf und zu. Anfangs ist nur „Ton“ zu sehen, wie beim Lautstärkeregler von macOS. VolMix merkt sich, wie du es zuletzt hattest.
- **Kompakter:** Im ⋯-Menü unter **Darstellung** stellst du die Größe der Bubbles (70 bis 120 %) und den Abstand zwischen ihnen ein.
- **Automatische Updates:** VolMix sucht selbst nach neuen Versionen. Im ⋯-Menü unter **Aktualisierung** stellst du ein, ob Updates von selbst kommen, ob sie gleich installiert werden oder VolMix vorher fragt, und ob du auch Testversionen bekommen willst. Jedes Update ist signiert.
- **Eigene Farbe:** Unter **Darstellung** → **Farbe wählen…** suchst du im Farbkreis eine Farbe für die Regler aus und übernimmst sie mit **OK**. **Standard** holt das Lavendel zurück.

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
