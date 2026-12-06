# VolMix

[![Tests](https://github.com/Namisabot/VolMix/actions/workflows/tests.yml/badge.svg?branch=main)](https://github.com/Namisabot/VolMix/actions/workflows/tests.yml)
[![Build](https://github.com/Namisabot/VolMix/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/Namisabot/VolMix/actions/workflows/build.yml)
[![codecov](https://codecov.io/gh/Namisabot/VolMix/graph/badge.svg)](https://codecov.io/gh/Namisabot/VolMix)

VolMix sets the volume of every app on your Mac separately and can mute any app.
It lives in the menu bar: one click on its icon opens floating glass bubbles in the
style of macOS Tahoe:

- **Sound:** overall volume, mute button and the choice of output device
  (for example speakers, headphones or a display)
- **System:** system sounds, alerts, Finder, Activity Monitor and other macOS
  services in one entry
- **Apps:** every open app with its own slider, mute button and, if you like, its
  own output device, even before it plays any sound. Apps that are playing sound are listed first when you open VolMix.
  The small arrow at the bottom of the Sound bubble shows and hides the list.

Settings are saved per app and applied automatically as soon as the app plays sound,
also after a restart. The **⋯** button in the Sound bubble opens the settings. Under
**App settings** („App-Einstellungen“) you choose, among other things, whether VolMix
starts when you log in (default: on). At the very bottom you quit VolMix (also possible
with a right-click on the icon).

Only one VolMix runs at a time: on start, an older copy that is still running is
closed. If the app file disappears (for example an ejected disk image), VolMix quits
on its own. If controlling an app fails, VolMix tries again with growing pauses so
that it does not put load on your Mac.

- Requires macOS 14.2 or later (made for macOS 26 Tahoe on Apple silicon)
- No extra driver needed: VolMix uses Apple's "Core Audio process taps".
- The first time you turn an app down, macOS asks once for permission to record
  system audio ("System Audio Recording Only"). VolMix needs this to make an app
  quieter. Nothing is recorded or saved.
- English and German: VolMix follows the language of your Mac (see
  [Language](#language)). Version 0.6.0 and older are German only, so the German
  labels are given below in brackets.

## Hiding and showing apps

You can hide apps you don't want to control:

- **Hide:** in the app's bubble, click the small crossed-out eye next to the
  percentage. The app disappears from the list right away.
- **Show again:** click **⋯** in the Sound bubble, then click **Hidden apps**
  („Ausgeblendete Apps“) to expand the list. It shows every hidden app, also ones that are not
  running right now. Click an app to bring it back.

A hidden app keeps its volume and its mute setting. VolMix remembers your choice,
also after a restart. "System" can be hidden as well.

## Choosing an output per app

New in version 0.7.0. Each app can play on its own device, for example music on
external speakers and everything else on the Mac.

- Click the small device symbol between the eye and the percentage in the app's
  bubble. A list opens with **System output** („Systemausgabe“, the default) and every
  connected output device. Click a device to send the app's sound there.
- The symbol turns the slider color while the app has its own device. A red dot means
  the device is not connected right now; until it is back, the app plays on the system
  output and switches back on its own.
- Choosing a device also works for "System". AirPlay devices (HomePod, Apple TV) are
  not offered, because macOS does not allow them reliably for this.
- Bluetooth devices such as AirPods add a noticeable delay, so sound may lag a little
  behind video. If that matters, choose the device for the whole Mac in the Sound
  bubble instead.
- **Remember output per app** („Ausgabe pro App merken“) in the **⋯** settings under
  **App settings**, default on: VolMix keeps each app's device, also after the app or VolMix restarts. When it is
  off, a choice only lasts while the app is running.
- An app on its own device always runs through VolMix, also at 100 %. When VolMix
  quits, every app plays on the system output again.

## Changing the look

New in version 0.6.0. The settings open as their own bubble to the left of the Sound
bubble, so you see every change right away.

- **Collapse and expand:** the small arrow at the bottom of the Sound bubble shows the
  app list (arrow down) or hides it (arrow up). At first the list is collapsed, so that
  VolMix only shows "Sound", like the volume control of macOS. VolMix remembers how you
  left it.
- **Size and spacing:** click **⋯** in the Sound bubble and expand **Appearance**
  („Darstellung“). **Size** („Größe“) makes the bubbles smaller or larger (70 to 120 %)
  and **Spacing** („Abstand“) sets the space between them and to the menu bar. The window always stays on the
  screen; if it doesn't fit, the list scrolls.
- **Color:** also under **Appearance**, **Choose color…** („Farbe wählen…“) opens a
  color wheel. The sliders show the color right away, **OK** keeps it. **Default**
  („Standard“) brings back the lavender.
- **Bubbles:** this switch (also under **Appearance**) turns the glass background behind the volume bubbles off
  and on. When it is off, you only see the sliders, icons and text, with a soft shadow
  so they stay readable on any background.
- **Expandable sections:** from version 0.7.0 the settings are grouped into
  **App settings**, **Updates**, **Appearance** and **Hidden apps**. A click on a title
  expands or collapses it. At first only **Updates** is open, and VolMix remembers how
  you left them. **Quit VolMix** always stays at the bottom.

## Language

New in version 0.7.0. VolMix speaks English and German. By default it uses the
language of your Mac: the first language in System Settings → General → Language &
Region that VolMix knows, otherwise English. To choose one yourself, click **⋯** in the
Sound bubble, expand **App settings** („App-Einstellungen“), click **Language**
(„Sprache“) and pick **System language**,
**Deutsch** or **English**. The change applies right away, also to the menu at the
menu bar icon, and VolMix remembers it.

## Automatic updates

From version 0.6.0 on, VolMix looks for new versions on its own: one minute after it
starts and then every 6 hours. Every update is signed, and VolMix only installs
updates with a valid signature. You can change this in the **⋯** settings under
**Updates** („Aktualisierung“):

- **Update automatically** („Automatisch aktualisieren“, default: on): looks for and
  downloads new versions on its own. When it is off, VolMix only looks when you click
  **Check now** („Jetzt suchen“).
- **Install right away** („Sofort installieren“; only shown when automatic updates are
  on, default: off): when it is on, VolMix installs an update right away and restarts
  as soon as its window is closed and no app that you turned down is playing sound.
  When it is off, VolMix only downloads the update and asks at the top of the window
  whether to install it.
- **Include test versions** („Auch Testversionen“, default: off): also gets the
  [test versions](https://github.com/Namisabot/VolMix/releases/tag/snapshot) that are
  made after every change.

## How it works (short version)

If an app is at 100 %, not muted and on the system output, VolMix doesn't touch it at
all. As soon as you turn an app down, mute it or give it its own device, VolMix routes
the sound of exactly this app through itself, lowers the volume if needed and plays it
on the right device. When you set it back, the routing is removed again.

Saved volumes are kept in `~/Library/Application Support/VolMix/volumes.json`. Next to
it are hidden apps in `hidden.json`, the output device per app in `outputs.json` (from 0.7.0),
the look and the language in `view.json` (from 0.6.0), the update settings in `update.json` (from 0.6.0)
and other settings in `settings.json`. Starting
at login uses the login items of macOS (System Settings → General → Login Items).

## Installing

Every version is published under
[Releases](https://github.com/Namisabot/VolMix/releases/latest) as a `.dmg` file,
together with detailed installation steps. In short:

1. Download the `.dmg` file, open it and drag **VolMix** onto **Applications**
   (replace an older version).
2. Open the **Terminal** app, paste this line and press Return:

   ```
   pkill -i volmix; xattr -cr /Applications/VolMix.app && codesign --force --deep -s - /Applications/VolMix.app && open /Applications/VolMix.app
   ```

VolMix is not registered with Apple, so macOS blocks every new version until you
allow it once. The line does that: it quits a running VolMix, removes the download
mark, signs the app for this Mac only and starts it. You need to do this once after
every new version you install by hand. A way without Terminal is described in the
installation steps of each release.

Want to try the latest state? After every change a
[test version](https://github.com/Namisabot/VolMix/releases/tag/snapshot) is published
automatically (marked as "Pre-release"). It is replaced with every change and shows
"Test version" and its commit in the **⋯** settings. With the **Include test versions**
switch, test versions arrive automatically.

## Development

Structure, building, tests and publishing versions are described in
[DEVELOPMENT.md](DEVELOPMENT.md).
