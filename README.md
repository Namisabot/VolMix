# VolMix

[![Tests](https://github.com/Namisabot/VolMix/actions/workflows/tests.yml/badge.svg?branch=main)](https://github.com/Namisabot/VolMix/actions/workflows/tests.yml)
[![Build](https://github.com/Namisabot/VolMix/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/Namisabot/VolMix/actions/workflows/build.yml)
[![codecov](https://codecov.io/gh/Namisabot/VolMix/graph/badge.svg)](https://codecov.io/gh/Namisabot/VolMix)

VolMix sets the volume of every app on your Mac separately and can mute any app.
It lives in the menu bar: one click on its icon opens floating glass bubbles in the
style of macOS Tahoe:

- **Sound:** overall volume, mute button and the choice of output device
  (for example speakers, headphones or a display)
- **System:** system sounds, alerts, Finder, Activity Monitor, System Settings and
  other macOS services in one entry
- **Apps:** every open app with its own slider, mute button and, if you like, its
  own output device and effects (plugins), even before it plays any sound. Apps that are playing sound are listed first when you open VolMix.
  The small arrow at the bottom of the Sound bubble shows and hides the list.

If you like, VolMix also draws pictures that move with the sound onto your desktop
(see [Visualizer](#visualizer-moving-pictures-on-the-desktop)).

Settings are saved per app and applied automatically as soon as the app plays sound,
also after a restart. The **⋯** button in the Sound bubble opens the settings. Under
**App settings** („App-Einstellungen“) you choose, among other things, whether VolMix
starts when you log in (default: on). At the very bottom you quit VolMix. A right-click
(or two-finger click) or a double-click on the menu bar icon opens VolMix with the
settings already open.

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

## Plugins (effects per app)

New in version 0.8.0. Give an app its own effects, for example an equalizer, reverb or
delay. The effects are plugins, so VolMix itself stays small. VolMix uses three plugin
formats:

- **Audio Units**, the format built into macOS. macOS already brings a set of its own
  (such as AUNBandEQ, AUMatrixReverb, AUDelay and AUPeakLimiter).
- **VST3** and **CLAP** (from 0.8.1), two formats many plugin makers offer, often as
  a free download.

How to use them:

- **Enable plugins:** click **⋯** in the Sound bubble and expand **Plugins**. The list
  has four groups that you can expand: **Audio Units by Apple** („Audio Units von
  Apple“), **Audio Units by other makers** („Audio Units anderer Hersteller“), **VST3**
  and **CLAP**. Each group shows how many of its plugins are on, for example **2 of 14
  on** („2 von 14 an“), and lists its plugins by maker. Switch on the ones you want to
  use; only these are offered in the app bubbles. After installing new plugins, click
  **Search again** („Neu suchen“). Plugins made only for Intel Macs are not listed.
- **Where VolMix looks for VST3 and CLAP:** in the folders that macOS plugins are
  normally installed to (`/Library/Audio/Plug-Ins/VST3` and `…/CLAP`, and the same in
  your home folder). If your plugins are somewhere else, click **Add folder …**
  („Ordner hinzufügen …“) next to **Folders for VST3 and CLAP** („Ordner für VST3 und
  CLAP“) and choose the folder; **×** removes it again. The search runs in the
  background, the list shows **Searching …** („Suche läuft …“) meanwhile. VolMix checks
  each plugin file in a separate helper, so a broken plugin can't stop VolMix while it
  searches, and it remembers the result, so the next start is quick.
- **Add a plugin to an app:** click the small puzzle piece with the "+" to the left of
  the eye in the app's bubble and pick a plugin. A small label shows its format (AU,
  VST3 or CLAP). Plugins the app already has are marked **already added** („schon
  drin“). An app can have up to 8 plugins.
- **Use it:** the app's plugins are listed under its slider as **Plugins · 2**, for
  example. A click on that line collapses or expands the list, and VolMix remembers it.
  Click a plugin's name to open its window; it stays open when VolMix closes. Plugins
  without their own window get one with a slider for every setting. The power button
  turns a plugin off (the sound passes by unchanged) and on again, **×** removes it.
- The sound runs through the plugins from top to bottom, then the app's volume is
  applied. **To change the order,** hold **⌘** and drag a plugin up or down.
- **Remember plugins per app** („Plugins pro App merken“) under **Plugins**, default
  on: VolMix keeps each app's plugins and their settings, also after the app or VolMix
  restarts. When it is off, the plugins only last while the app is running.
- An app with a plugin switched on always runs through VolMix, also at 100 %. Some
  plugins add a small delay.
- If a plugin is no longer on your Mac, it stays in the list, greyed out, and comes
  back with its settings once it is installed again.
- If a plugin can't be loaded or doesn't work, its icon turns red and the sound passes
  by unchanged. Plugins without a window of their own get one with a slider for every
  setting. VST3 and CLAP plugins without a window of their own show a short note
  instead.
- If you use the same plugin as Audio Unit and as VST3 or CLAP, the formats are
  separate entries: settings you make in one don't carry over to the other.

## Visualizer (moving pictures on the desktop)

New after version 0.8.1. VolMix can draw pictures that move with the sound onto your
desktop: behind all windows and behind the desktop icons, in place of the wallpaper.
The pictures are MilkDrop presets, small programs that turn sound into colors and
shapes.

- **Switch it on:** click **⋯** in the Sound bubble, expand **Visualizer** and switch
  on **Show on the desktop** („Auf dem Desktop anzeigen“). The picture fades in while
  sound plays and fades out again after a few seconds of silence, so it costs nothing
  while your Mac is quiet. It also pauses when windows cover the whole desktop.
- **Which sound moves the picture:** everything that plays on your Mac, the way VolMix
  plays it: an app you turned down or muted in VolMix moves the picture less or not at
  all. To let only one app move the picture, add the plugin **VolMix Visualizer** to
  that app with the puzzle piece (see [Plugins](#plugins-effects-per-app)); it is
  always in the list under **CLAP** and leaves the sound unchanged. While at least one
  app has it, only the sound of these apps counts.
- **Arrows in the Sound bubble:** while the Visualizer is on, three small buttons
  appear at the top of the Sound bubble: **previous preset**, **auto** and **next
  preset**. With **auto** on, presets change by themselves; click it to keep the
  current one. The name of the current preset is shown in the settings.
- **Change after** („Wechsel nach“) sets how many seconds a preset stays, and **Blend**
  („Überblenden“) how long one preset blends into the next.
- **Frame rate** („Bildrate“) is 30 frames a second at first. **Full resolution**
  („Volle Auflösung“) draws every pixel of the screen; when it is off, the picture is
  at most 1280 pixels wide and is enlarged, which looks nearly the same and needs much
  less power. **Energy saver** („Sparmodus“) draws 15 frames a second at half the
  resolution. **Show frame rate** („Bildrate anzeigen“) shows the measured rate next to
  the preset's name.
- **Also on battery** („Auch im Akkubetrieb“), default off: without it the Visualizer
  rests while your Mac runs on battery.
- **Picture delay** („Bild verzögern“) lets the picture wait for the sound, for outputs
  you hear a little late, such as Bluetooth headphones.
- **Screen** („Bildschirm“): with more than one display, choose the one that shows the
  picture.
- **Presets:** 24 presets come with VolMix. **Large collection** („Große Sammlung“)
  offers more than 9,000 more as one download of about 31 MB: click **Look for it**
  („Nachsehen“), then **Download** („Laden“). VolMix only goes online for this when you
  click, checks the file after the download and reads the presets straight from it.
  With **Look for a newer collection** („Neuere Sammlung suchen“) on, VolMix looks at
  most once a day, when you open the settings, and offers **Update** („Aktualisieren“);
  it never downloads by itself.
- **Your own preset folders** („Eigene Preset-Ordner“): **Add folder …** („Ordner
  hinzufügen …“) adds a folder with MilkDrop presets (`.milk`) or ZIP files of presets,
  **×** removes it again.
- While the Visualizer is on, VolMix listens to the sound of your Mac, so macOS shows
  its sign for system audio recording the whole time and asks for the permission once
  (see above). Nothing is recorded or saved. The picture is drawn by a small helper of
  VolMix's own; if it stops, VolMix starts it again.

The Visualizer is drawn by [lactea](https://github.com/FionaPreroll/lactea), a MilkDrop
engine written in Rust, and how it lives on the desktop (the window behind the icons,
the preset collection, the settings) is taken from
[infrasonic](https://github.com/FionaPreroll/infrasonic), with the kind permission of
its author. The presets come from the "Cream of the Crop" collection of the
[projectM](https://github.com/projectM-visualizer/presets-cream-of-the-crop) project.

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
  **App settings**, **Updates**, **Appearance**, **Plugins** (from 0.8.0),
  **Visualizer** and **Hidden apps**. A click on a title
  expands or collapses it. At first only **Updates** is open, and VolMix remembers how
  you left them. **Quit VolMix** always stays at the bottom.

## Bug report

If something doesn't work, click **Export bug report** („Fehlerbericht exportieren“) in
the **⋯** settings, right above **Quit VolMix**. VolMix saves a text file and shows it in
the Finder, ready to attach to a message or an issue. It lists the version of VolMix and
macOS, the settings (also the Visualizer's, without folder or screen names), the apps
VolMix changes (volume, output, plugins and whether they work) and the recent log, with the names of these apps and of the plugins you use. Your
user folder is shown as `~`; other folders, for example your own plugin folders, keep
their names. Device names and messages that plugins write themselves are left out, and
nothing is sent anywhere by itself.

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
  on, default: off): when it is on, VolMix installs a downloaded update without asking:
  as soon as its window is closed and no app that you turned down or gave plugins is
  playing sound, it installs the update and restarts. **Install** („Installieren“) in
  the settings does it right away.
  When it is off, VolMix only downloads the update and asks at the top of the window
  whether to install it.
- **Include test versions** („Auch Testversionen“, default: off): also gets the
  [test versions](https://github.com/Namisabot/VolMix/releases/tag/snapshot) that are
  made after every change.

## How it works (short version)

If an app is at 100 %, not muted, on the system output and without plugins, VolMix
doesn't touch it at all. As soon as you turn an app down, mute it, give it its own
device or switch on a plugin, VolMix routes the sound of exactly this app through
itself, runs it through the plugins, lowers the volume if needed and plays it on the
right device. When you set it back, the routing is removed again.

Saved volumes are kept in `~/Library/Application Support/VolMix/volumes.json`. Next to
it are hidden apps in `hidden.json`, the output device per app in `outputs.json` (from 0.7.0),
the plugins per app and their settings in `plugins.json` (from 0.8.0; from 0.8.1 also
your own plugin folders), the result of the plugin search in
`~/Library/Caches/VolMix/plugin-scan.json` (from 0.8.1, safe to delete),
the look and the language in `view.json` (from 0.6.0), the update settings in `update.json` (from 0.6.0),
the Visualizer's settings in `visualizer.json` and its large preset collection in the
folder `visualizer` (safe to delete, VolMix offers the download again)
and other settings in `settings.json`. Starting
at login uses the login items of macOS (System Settings → General → Login Items).
From 0.8.0, VolMix keeps a short log in `~/Library/Logs/VolMix/volmix.log` (at most
about 1 MB, older entries are dropped); bug reports are saved next to it.

## Installing

Every version is published under
[Releases](https://github.com/Namisabot/VolMix/releases/latest) as a `.dmg` file,
together with detailed installation steps. In short:

1. Download the `.dmg` file, open it and drag **VolMix** onto **Applications**
   (replace an older version).
2. Open the **Terminal** app, paste this line and press Return:

   ```
   pkill -i volmix; xattr -cr /Applications/VolMix.app && codesign --force --deep -s - --preserve-metadata=entitlements,flags,runtime /Applications/VolMix.app && open /Applications/VolMix.app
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
