## What's new

- **Collapse:** a small arrow at the bottom of the Sound bubble ("Ton") shows and hides the app list. At first only "Ton" is visible, like the volume control of macOS. VolMix remembers how you left it.
- **Settings next to the bubbles:** **⋯** now opens the settings as their own bubble to the left of "Ton", so you see every change right away.
- **More compact:** under **Darstellung** (appearance) you set the size of the bubbles (70 to 120 %) and the spacing between them and to the menu bar. The window always stays on the screen; if it doesn't fit, the list scrolls.
- **Your own color:** under **Darstellung** → **Farbe wählen…** (choose color) pick a color for the sliders in the color wheel and keep it with **OK**. **Standard** (default) brings back the lavender.
- **Bubbles on or off:** the **Bubbles** switch under **Darstellung** hides the glass background behind the volume bubbles, so only sliders, icons and text are left.
- **Automatic updates:** VolMix looks for new versions on its own. Under **⋯** → **Aktualisierung** (updates) you choose whether updates come on their own, whether they are installed right away or VolMix asks first, and whether you also want test versions. Every update is signed.

The app's interface is in German. Labels are given in **bold** with their English meaning.

## How to install this version

1. If VolMix is running: in the Sound bubble click **⋯** → **VolMix beenden** (quit VolMix), or right-click the icon in the menu bar.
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
