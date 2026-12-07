This version is built, tested and replaced here automatically after every change. It is meant for trying things out. The official version is under [Releases → Latest](https://github.com/Namisabot/VolMix/releases/latest). In the VolMix settings (**⋯**), a test version shows "Test version" („Testversion“) and its commit. With **⋯** → **Updates** („Aktualisierung“) → **Include test versions** („Auch Testversionen“), test versions arrive automatically.

## Installing

1. If VolMix is running: in the Sound bubble click **⋯** → **Quit VolMix** („VolMix beenden“).
2. Under **Assets** below, download the `.dmg` file, open it and drag **VolMix** onto **Applications** (replace the old version).
3. Open the **Terminal** app, paste this line and press Return:

```
pkill -i volmix; xattr -cr /Applications/VolMix.app && codesign --force --deep -s - --preserve-metadata=entitlements,flags,runtime /Applications/VolMix.app && open /Applications/VolMix.app
```

Back to the official version: the same steps with the file from [Latest](https://github.com/Namisabot/VolMix/releases/latest).
