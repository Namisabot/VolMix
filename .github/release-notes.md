## What's new

- **Plugins per app:** give an app its own effects, for example an equalizer, reverb or delay. VolMix uses Audio Unit plugins, the plugin format built into macOS. macOS already brings some (such as AUNBandEQ, AUMatrixReverb and AUDelay), and plugins from other makers work too.
- **Enable first:** in the **⋯** settings, expand **Plugins**. It lists every effect plugin on your Mac by maker; switch on the ones you want to use. **Search again** („Neu suchen“) finds newly installed plugins.
- **Add to an app:** click the puzzle piece with the "+" to the left of the eye in an app's bubble and pick a plugin. The app's plugins appear under its slider (**Plugins · N**, collapsible). Click a plugin to open its window, use the power button to turn it off and on, and **×** to remove it.
- **Order:** the sound runs through the plugins from top to bottom. Hold **⌘** and drag a plugin to change the order.
- **Remember or not:** **Remember plugins per app** („Plugins pro App merken“) under **Plugins** decides whether VolMix keeps each app's plugins and their settings (default) or only while the app is running.
- **Settings from the menu bar:** a right-click (or two-finger click) or a double-click on the VolMix icon opens VolMix with the settings already open. **Quit VolMix** („VolMix beenden“) is at the very bottom there; the small menu on right-click is gone.
- **Fixed:** after an update was installed in the background, an app that VolMix turned down could go silent until VolMix was restarted. VolMix now installs an update only right before it restarts. This works from the next update after 0.8.0 on, so if VolMix updated itself to 0.8.0, please quit and start it once.
- **Bug report:** **Export bug report** („Fehlerbericht exportieren“) right above **Quit VolMix** saves a text file with what VolMix is doing and its recent log, and shows it in the Finder. Handy to pass on when something doesn't work.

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
pkill -i volmix; xattr -cr /Applications/VolMix.app && codesign --force --deep -s - /Applications/VolMix.app && open /Applications/VolMix.app
```

**Without Terminal:** double-click VolMix in "Applications" and click **Done** in the message. Then open Apple menu → **System Settings** → **Privacy & Security**, scroll all the way down and click **Open Anyway** next to "VolMix was blocked …".

If macOS then asks for permission to record system audio: **Allow**. VolMix needs this to control the volume of other apps. Nothing is recorded.

On first start VolMix adds itself as a login item. macOS may show a short notification about it. You find the entry under System Settings → General → Login Items.

From version 0.6.0 on, VolMix can update itself, so you normally only need these steps once.
