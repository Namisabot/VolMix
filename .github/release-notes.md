## What's new

- **Visualizer:** VolMix can now draw pictures that move with the sound onto your desktop, behind all windows and icons. Click **⋯** in the Sound bubble, expand **Visualizer** and switch on **Show on the desktop** („Auf dem Desktop anzeigen“). The picture follows everything you hear and rests while your Mac is silent or on battery. Three small buttons at the top of the Sound bubble go to the previous or next preset and switch the automatic change on and off. 24 presets come with VolMix; more than 9,000 more are one click away under **Large collection** („Große Sammlung“). To let only one app move the picture, add the plugin **VolMix Visualizer** to it with the puzzle piece. Drawn by [lactea](https://github.com/FionaPreroll/lactea), with parts from [infrasonic](https://github.com/FionaPreroll/infrasonic).
- **VST3 and CLAP plugins:** besides Audio Units, VolMix now also uses plugins in the VST3 and CLAP formats, which many plugin makers offer, often for free. They work like Audio Units: switch them on in the settings, add them to an app with the puzzle piece, click one to open its window.
- **Plugins in groups:** in the **⋯** settings under **Plugins**, the list now has four groups you can expand: **Audio Units by Apple** („Audio Units von Apple“), **Audio Units by other makers** („Audio Units anderer Hersteller“), **VST3** and **CLAP**. Each shows how many of its plugins are on. VolMix remembers which groups are open.
- **Your own plugin folders:** VolMix looks for VST3 and CLAP in the usual macOS folders. If yours are elsewhere, click **Add folder …** („Ordner hinzufügen …“) next to **Folders for VST3 and CLAP** („Ordner für VST3 und CLAP“); **×** removes a folder again.
- **Search in the background:** the search for VST3 and CLAP runs in the background and doesn't hold up VolMix. Each VST3 and CLAP file is checked in a separate helper, so a broken plugin can't stop VolMix, and the result is remembered for the next start.
- **System Settings under System:** System Settings („Systemeinstellungen“) is no longer listed as an app of its own; its sounds are part of **System** now, like the Finder and Activity Monitor.
- **Games from a launcher:** some game launchers start a game's window and its sound as two separate processes, and macOS counts the sound as the launcher's. VolMix now gives that sound to the game, so its slider and mute act on what you hear.
- **Safer plugin search:** a broken or harmful plugin can no longer fill up VolMix's memory or hold up the search for plugins. VolMix stops waiting for a plugin after 20 seconds and cleans up everything the plugin left running.
- **Format label:** in an app's bubble and when picking a plugin, a small label shows whether it is an AU, VST3 or CLAP.

If VolMix updated itself from 0.7 or older, please quit it once and start it again: older versions installed updates while still running, which could leave an app silent until the next start.

If your VolMix is still in German, the steps below give the German labels in brackets.

## How to install this version

1. If VolMix is running: in the Sound bubble click **⋯** → **Quit VolMix** („VolMix beenden“). Older versions also have **Quit VolMix** when you right-click the icon in the menu bar.
2. Under **Assets** below, click the file **VolMix_…_aarch64.dmg**. It lands in your "Downloads" folder.
3. Double-click the file. In the window that opens, drag **VolMix** onto the **Applications** folder. If your Mac asks whether to replace the old version: **Replace**. Please don't start VolMix directly from this window, always from "Applications".
4. Close the window and eject the mounted "VolMix" disk (in the Finder sidebar, click ⏏ next to "VolMix").

### Allowing it (once per new version)

VolMix is not registered with Apple, so macOS blocks every new version until you allow it once.

**Fastest way:** open the **Terminal** app, paste this line and press Return:

```
pkill -i volmix; xattr -cr /Applications/VolMix.app && codesign --force --deep -s - --preserve-metadata=entitlements,flags,runtime /Applications/VolMix.app && open /Applications/VolMix.app
```

**Without Terminal:** double-click VolMix in "Applications" and click **Done** in the message. Then open Apple menu → **System Settings** → **Privacy & Security**, scroll all the way down and click **Open Anyway** next to "VolMix was blocked …".

If macOS then asks for permission to record system audio: **Allow**. VolMix needs this to control the volume of other apps. Nothing is recorded.

On first start VolMix adds itself as a login item. macOS may show a short notification about it. You find the entry under System Settings → General → Login Items.

From version 0.6.0 on, VolMix can update itself, so you normally only need these steps once.
