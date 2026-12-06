## What's new

- **Output per app:** every app bubble has a small device symbol between the eye and the percentage. Click it to choose where the app plays: **System output** („Systemausgabe“) or any connected device, for example music on external speakers and everything else on the Mac. If the device is unplugged, the app plays on the system output and switches back as soon as the device returns.
- **Remember or not:** the switch **Remember output per app** („Ausgabe pro App merken“) in the **⋯** settings under **App settings** decides whether VolMix keeps each app's device (default) or only while the app is running.
- Bluetooth devices add a noticeable delay, so sound may lag a little behind video. If that matters, choose the device for the whole Mac in the Sound bubble instead. AirPlay devices are not offered, because macOS does not allow them reliably for this.
- **English and German:** VolMix now follows the language of your Mac. Under **⋯** → **App settings** → **Language** you can choose **System language**, **Deutsch** or **English**.
- **Tidier settings:** the settings are grouped into **App settings**, **Updates**, **Appearance** and **Hidden apps**, each expanded and collapsed with a click on its title. At first only **Updates** is open, and VolMix remembers how you leave them.

If your VolMix is still in German, the steps below give the German labels in brackets.

## How to install this version

1. If VolMix is running: in the Sound bubble click **⋯** → **Quit VolMix** („VolMix beenden“), or right-click the icon in the menu bar.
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
