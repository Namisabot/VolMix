Diese Version wird bei jeder Änderung automatisch gebaut, getestet und hier ersetzt. Sie ist zum Ausprobieren gedacht. Die offizielle Version steht unter [Releases → Latest](https://github.com/Namisabot/VolMix/releases/latest). Im ⋯-Menü von VolMix steht bei einer Testversion „Testversion“ und der Stand. Mit ⋯ → **Aktualisierung** → **Auch Testversionen** kommen Testversionen automatisch.

## Installieren

1. Falls VolMix läuft: in der Ton-Bubble auf **⋯** → **VolMix beenden**.
2. Unten bei **Assets** die `.dmg`-Datei laden, öffnen und **VolMix** auf **Programme** ziehen (alte Version ersetzen).
3. Programm **Terminal** öffnen, diese Zeile einfügen und Enter drücken:

```
pkill -i volmix; xattr -cr /Applications/VolMix.app && codesign --force --deep -s - /Applications/VolMix.app && open /Applications/VolMix.app
```

Zurück zur offiziellen Version: dieselben Schritte mit der Datei aus [Latest](https://github.com/Namisabot/VolMix/releases/latest).
