## What's new

- **Plugins for the whole sound:** the Sound bubble („Ton“) now has the puzzle piece too. Plugins you add there work on everything your Mac plays on the system output, for example one equalizer for all apps. Apps you send to an output of their own are not affected.
- **Games from a launcher:** some game launchers start a game's window and its sound as two separate processes, and macOS counts the sound as the launcher's. VolMix now gives that sound to the game, so its slider and mute act on what you hear.
- **Safer plugin search:** a broken or harmful plugin can no longer fill up VolMix's memory or hold up the search for plugins. VolMix stops waiting for a plugin after 20 seconds and cleans up everything the plugin left running.
- **Better protected:** VolMix now uses the protection macOS offers apps against tampering (Hardened Runtime), with only the exceptions it needs, for example to load your plugins.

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
