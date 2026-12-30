# Developing VolMix

Everything you need to build, test and publish VolMix. What VolMix does and how to
install it is in the [README](README.md).

## Structure

| Folder | Contents |
| --- | --- |
| `volmix-core/` | The logic without any macOS code: which apps appear, when sound is routed, sound math, plugin chains, saving, window placement. Fully tested. |
| `volmix-audio/` | The macOS side (Core Audio taps, devices, app icons, Audio Unit, VST3 and CLAP plugins) |
| `volmix-visualizer/` | The Visualizer's picture: preset lists, reading presets from folders and ZIP archives, drawing with lactea and wgpu, and the helper process with its window on the desktop |
| `volmix-visualizer-clap/` | The CLAP plugin "VolMix Visualizer", which sends one app's sound to the helper |
| `src-tauri/` | The menu bar app (Tauri 2) |
| `ui/` | The interface (HTML/CSS/JavaScript) |
| `locales/` | All texts of the interface, one file per language (`de.json`, `en.json`) |
| `fuzz/` | Random tests (fuzzing) for `volmix-core`, with its own Cargo workspace |
| `scripts/` | `visualizer-plugin.sh` builds the Visualizer's CLAP plugin as a bundle for the app |
| `.github/` | Workflows, Dependabot, Codecov and the texts for releases |

## Texts and languages

Every text the app shows lives in `locales/<language>.json`: one key per text, with
placeholders in braces such as `{name}`. `volmix-core/src/i18n.rs` loads the files and
picks the language (the one chosen in the settings, otherwise the first language of the
Mac that VolMix knows, otherwise English). The interface gets the whole table from the
app; in `ui/index.html` the elements only carry keys (`data-i18n`, `data-i18n-title`,
`data-i18n-label`), and `ui/main.js` uses `t("key", { name })`.

To add a language, copy `locales/en.json`, translate the texts (keep the keys and
placeholders), and add the language to `Lang` in `volmix-core/src/i18n.rs`. The unit
tests check that every language has the same keys and placeholders as English, that
every key the interface or the app uses exists, and that no text is left unused.

## Plugins

Plugins are split into a part that does not care about the plugin format and one
adapter per format (Audio Unit, VST3, CLAP).

- `volmix-core/src/fx.rs`: what is chosen and how it is saved (`plugins.json`), and the
  chain that runs in the audio thread. A plugin has an id with its format in front
  (`au:aufx:nbeq:appl`, `vst3:<class id in hex>`, `clap:<plugin id>`). A loaded plugin is an `Effect`
  (sound, called in the audio thread) plus a `Control` (saving its settings, opening
  its window). The audio thread never waits: if the chain is being changed, one buffer
  passes without plugins.
- `volmix-core/src/mixer.rs`: loads and unloads plugins for running apps, at most two
  per pass, never while the mixer is being created (that runs on the main thread). A
  tap is needed as soon as a plugin is switched on. Settings are saved every 15 seconds
  and when an app or VolMix quits. The VST3/CLAP search runs in the background: the
  mixer picks up new results at the start of each pass, and while it runs, plugins
  that weren't found yet show "Loading" instead of "No longer on this Mac".
- `volmix-audio/src/plugin.rs`: the Audio Unit adapter. Finds effects with
  `AVAudioUnitComponentManager` (Apple silicon only), loads them with
  `AUAudioUnit`, renders stereo 32-bit float through the `renderBlock` (the input bus
  must be enabled before `allocateRenderResources`, otherwise many units, Apple's
  included, never pull their input and answer `kAudioUnitErr_NoConnection`), saves
  `fullState` as a binary property list in Base64, and shows the plugin's own view (or
  `AUGenericViewController`) in a window.

- `volmix-audio/src/scan.rs`: finds `.vst3` and `.clap` bundles in the standard
  folders (`/Library/Audio/Plug-Ins/VST3`, `…/CLAP`, the same under `~`), in
  `CLAP_PATH` and in the user's own folders (saved in `plugins.json`). Each bundle is
  opened in a child process (`VolMix --volmix-scan <vst3|clap> <bundle>`, at most 4 at
  a time, 20 seconds each) that prints one JSON line per effect, so a plugin that
  crashes or hangs while loading can't take VolMix down. `volmix-core/src/child.rs`
  runs it: at most 256 KiB of output are read, the child gets its own process group
  that is killed when it ends, and VolMix never waits past the time limit, even if
  a process the plugin started keeps the output open (red-team test, 15.12.2026: a
  test plugin printing 1 GB made VolMix grow to about 1 GB, and a leftover process
  held up the search for minutes). Results are cached per bundle
  in `~/Library/Caches/VolMix/plugin-scan.json` and only checked again when the bundle
  changes; bundles that failed are only tried again on **Search again**. Because of
  this child mode, `scan::child_main()` must be the first call in `main()` (also in
  examples that scan).
- `volmix-audio/src/host.rs`: what both adapters share: loading a bundle
  (`CFBundle`, Apple silicon only, kept loaded), running code on the main thread with
  a time limit, and the editor window.
- `volmix-audio/src/vst3.rs`: the VST3 adapter (crate `vst3`, bindings without C++).
  Takes classes of the category "Audio Module Class" that are effects, connects
  component and controller, passes parameter changes from the window to the audio
  thread, and saves component and controller state together (`VM3S`, length, both
  blobs, Base64).
- `volmix-audio/src/clap.rs`: the CLAP adapter (crate `clap-sys`). Takes plugins with
  the feature `audio-effect`, implements the host extensions for threads, GUI,
  latency, state, parameters, audio ports and log, and runs everything that CLAP wants
  on the main thread there.

Create, activate, window and state calls of VST3 and CLAP run on the main thread; the
plugins themselves run inside VolMix (only the search uses a separate process).

A new format needs an adapter like these that returns `PluginInfo` from a scan and
`Loaded { effect, control }` for a `Slot`; the backend sends each id to the right
adapter by its prefix.

## Visualizer

The picture is drawn by a second process, so a graphics problem or a preset that hangs
can't stop the mixer: VolMix starts its own program again with `--volmix-visualizer`
(`volmix-visualizer/src/helper.rs`).

- **The helper** opens a borderless window one level below the desktop icons
  (`desktop.rs`), draws MilkDrop presets into it with
  [lactea](https://github.com/FionaPreroll/lactea) on wgpu/Metal (`render.rs`) and
  pumps the AppKit events itself. VolMix sends commands as JSON lines on the helper's
  standard input (`vis::Command`: `draw`, `sources`, `step`, `quit`), the helper
  answers with status lines on its standard output (`vis::Status`) and logs to
  standard error, which VolMix copies into its own log. The helper ends when its input
  closes. `src-tauri/src/vis.rs` watches it and starts it again with growing pauses
  (`vis::Restarts`).
- **The sound** reaches the helper as small packets on a Unix datagram socket,
  `~/Library/Caches/VolMix/visualizer.sock` (`volmix-core/src/visfeed.rs`). Every
  sender has a source id: `MASTER` for the sound of the whole Mac, ids from `APP_PART`
  for apps VolMix plays itself, all others for instances of the plugin. `visfeed::Mix`
  takes the plugin's sources while one of them sends and otherwise adds up the others.
  The audio thread only writes into a ring; a thread of its own sends the packets.
- **The whole Mac:** while the Visualizer is on, `volmix-audio/src/listen.rs` holds a
  global tap that does not mute anything and leaves out VolMix itself and every app
  VolMix already routes. Those apps send what VolMix plays for them instead (after
  plugins and volume, `AppTap::feed_visualizer`), so nothing counts twice and the
  picture follows what is heard.
- **The plugin** (`volmix-visualizer-clap`, id `com.namisabot.volmix.visualizer`)
  passes the sound through and sends a copy to the socket.
  `scripts/visualizer-plugin.sh` builds it and puts it together as
  `target/clap/VolMix Visualizer.clap`; `tauri.conf.json` runs the script before
  bundling (`beforeBundleCommand`) and copies the bundle to
  `VolMix.app/Contents/Resources/CLAP/`, where the plugin search looks first
  (`scan::bundled_dir`). It is always switched on in the plugin list.
- **Presets:** 24 are compiled in (`volmix-visualizer/assets/presets`, see
  `assets/NOTICE.md`). The large collection is a ZIP from the releases of lactea;
  `src-tauri/src/vis.rs` downloads it on request, checks size and SHA-256 against the
  index and keeps it packed: `archive.rs` reads single presets from the ZIP.
- `archive.rs`, `collections.rs` and parts of `render.rs` and `desktop.rs` are taken
  from [infrasonic](https://github.com/FionaPreroll/infrasonic) (GPL-3.0-only there)
  with its author's permission and adapted; each file says so at its top. lactea is
  under MIT or Apache-2.0.

## Log and bug report

- `volmix-core/src/journal.rs`: the log. Messages come through the `log` crate
  (`log::info!`, `log::warn!`); VolMix's own from "info", other crates' only warnings
  and errors, and panics too. They go to `~/Library/Logs/VolMix/volmix.log` (512 KB,
  then it becomes `volmix.old.log`) and the last lines stay in memory. Never log from
  the audio thread: there, plugins and taps only count in atomics, which the report
  reads.
- `volmix-core/src/report.rs` builds the text of **Export bug report**;
  `Mixer::diagnostics` adds the mixer part (only apps VolMix changes, routing and chain
  counters, each plugin's `Health`). No device names or uids, the home folder becomes
  `~`. Text a plugin writes itself (CLAP `host_log`) is logged with the target
  `report::PLUGIN_MESSAGES`: it stays in the log file but not in the report, because a
  plugin can write anything there (a licence name, for example).
- A plugin adapter reports problems through `Control::health()`: `broken` turns the
  plugin red in the interface, `detail` goes into the report.

## Building it yourself

Needs a Mac with Rust and the Tauri command line:

```sh
cargo install tauri-cli --version "^2" --locked
cargo tauri build --bundles app
```

## Signature and Hardened Runtime

VolMix is signed ad hoc (`signingIdentity: "-"`, no Apple developer account) with the
Hardened Runtime switched on (`hardenedRuntime` in `tauri.conf.json`). Among other
things it keeps other programs from injecting code through `DYLD_…` variables and so
using VolMix's permission to record system audio. `src-tauri/Entitlements.plist` lists
the exceptions VolMix needs to work as before:

| Entitlement | Why |
| --- | --- |
| `com.apple.security.device.audio-input` | Read audio through Core Audio: the tapped apps arrive as input. Without it only silence arrives. |
| `com.apple.security.cs.disable-library-validation` | Load plugins from other makers (Audio Unit, VST3, CLAP), in the app and in the search helper. |
| `com.apple.security.cs.allow-jit`, `com.apple.security.cs.allow-unsigned-executable-memory` | Some plugins create code at run time (a built-in script language, copy protection). Music apps usually allow it. |

Left out on purpose: `com.apple.security.cs.allow-dyld-environment-variables` and
`com.apple.security.get-task-allow`. `build.yml` checks the flag and every entitlement
of the built app, also after re-signing it with the Terminal line from the install
steps (`--preserve-metadata=entitlements,flags,runtime` keeps both). The `plugins` job
loads the test plugins with the finished app (`--volmix-scan`).

## Tests

All of the logic lives in `volmix-core` and can be tested without a Mac. Instead of
real apps and audio devices it uses a simulated environment there (feature `testing`).

- **Unit tests** check every rule on its own. They run on every change and must cover
  at least 90 % of the lines ([Codecov](https://codecov.io/gh/Namisabot/VolMix)).
  The macOS side has a few unit tests of its own (plugin ids, plugin search, VST3
  settings format); they only run on a Mac (`cargo test -p volmix-audio --lib`), in
  `build.yml`.
- **Visualizer:** `volmix-visualizer` and `volmix-visualizer-clap` have unit tests of
  their own that really draw: on Linux (`tests.yml`) with Vulkan in software (lavapipe,
  package `mesa-vulkan-drivers`), on the Mac (`build.yml`) with Metal. Without any
  graphics the drawing tests skip themselves, unless `VOLMIX_NEED_GPU` is set, as in
  the workflows. After the build, `build.yml` checks that the plugin is in the app and
  found by the plugin search, and runs the helper of the finished app for 8 seconds.
- **Start test:** every change is built on a Mac. The finished app is started there
  as a trial and may use at most 20 % CPU while idle.
- **Plugin check:** after the start test, `build.yml` runs
  `cargo run --release -p volmix-audio --example plugin_check`. It loads every effect
  plugin on the runner (Audio Units of macOS, and VST3/CLAP in the standard folders),
  opens its window and sends a test tone through it; VST3 and CLAP plugins are also
  saved and loaded again with their settings. Every plugin is checked in its own
  process (`plugin_check --volmix-check <id>`), so one that crashes or hangs only
  marks its own row. Because the runner has no VST3 or CLAP
  plugins, a second job (`plugins`, after the build, only for pushes and pull
  requests) builds two example plugins of [NIH-plug](https://github.com/robbert-vdh/nih-plug)
  (`gain` without and `gain_gui_egui` with a window, pinned to one commit) as VST3 and
  CLAP, copies them to the standard folders and runs the same check. It runs without
  the `release` environment and with read-only rights, because it builds code from
  outside. The result is shown in the summary of the run; it is for
  information only and doesn't stop the build.
- **Soak test:** simulates long running times with many random events (apps start
  and quit, sound, sliders, device changes, plugins added, removed, broken or
  uninstalled, errors) and checks all rules after every step.
- **Fuzzing:** feeds the logic with millions of random inputs, for example broken
  settings files, unusual audio buffers or plugins that return nonsense. There are five targets: `settings_file`,
  `audio_render`, `device_data`, `app_grouping`, `mixer_events`.

```sh
cargo test -p volmix-core --features testing                     # unit tests
cargo test -p volmix-visualizer -p volmix-visualizer-clap        # Visualizer
SOAK_SECONDS=300 cargo test --release -p volmix-core --features testing \
  --test soak -- --ignored --nocapture                           # soak test, 5 minutes
cd fuzz && cargo +nightly fuzz run mixer_events                   # fuzzing
```

The soak test prints a `SOAK_SEED` at the start. With the same number
(`SOAK_SEED=… cargo test …`) a failure can be repeated exactly.

## Workflows (GitHub Actions)

| Workflow | When | What |
| --- | --- | --- |
| `tests.yml` | every change on `main`, every pull request | Unit tests with coverage (at least 90 %), results to Codecov; the Visualizer's tests, drawing in software |
| `build.yml` | every change on `main`, every pull request, by button, tag `v…` | Build on a Mac, test the logic, start test. Then, depending on the trigger, publish a test version or a release (see below). |
| `long-tests.yml` | Mondays 00:30 UTC and by button | Fuzzing (10 minutes per target by default) and soak test (20 minutes by default). Test cases that were found are kept and reused next time. |
| `codeql.yml` | every change on `main`, every pull request, Mondays | Security checks for Rust (on an Intel Mac, which GitHub has more of), JavaScript and the workflows themselves |

Every Monday Dependabot suggests grouped updates for the Rust crates (also in
`fuzz/`) and for the workflows. New versions are only suggested after 7 days.

All actions are pinned to a commit, with their version as a comment (for example
`actions/checkout@3d3c42e… # v7.0.1`); Dependabot updates these pins.
`dtolnay/rust-toolchain` is pinned to a commit of its `master` branch, which
Dependabot does not follow: move that pin by hand now and then. The Tauri command
line tool comes from npm in a fixed version, `TAURI_CLI_VERSION` in `build.yml`;
raise it together with the `tauri` crate.

## Test versions and releases

- **Test version:** after every change on `main`, `build.yml` publishes the
  pre-release [`snapshot`](https://github.com/Namisabot/VolMix/releases/tag/snapshot)
  with the `.dmg`. It replaces the previous one every time and never pushes aside the
  official version ("Latest"). `VOLMIX_COMMIT` is set for that build, so the app shows
  "Test version" and the commit in its settings. The text is in
  `.github/snapshot-notes.md`.
- **Test version numbers:** `<version>-snapshot.<run>`, for example
  `0.6.0-snapshot.57`. If the version from `tauri.conf.json` has already been
  released, the test version takes the next one (`0.6.1-snapshot.58`). This way the
  automatic updates sort every test version correctly between the official versions.
- **Publishing a new version:**
  1. Raise the version number in `src-tauri/tauri.conf.json` and in the
     `Cargo.toml` of `volmix-core`, `volmix-audio`, `volmix-visualizer`,
     `volmix-visualizer-clap` and `src-tauri`
     (then `cargo update -w`, and in `fuzz/` `cargo update -p volmix-core`).
  2. Update the "What's new" section in `.github/release-notes.md`.
  3. Under Actions → "VolMix bauen" → "Run workflow", start the workflow. The release
     is called `v<version>` and marked as "Latest". If it already exists, only its
     files are replaced.

## Automatic updates

VolMix uses [tauri-plugin-updater](https://v2.tauri.app/plugin/updater/). The rules
(which version, when to check, when to restart) are in `volmix-core/src/update.rs`,
downloading and installing in `src-tauri/src/update.rs`.

- **Signature:** every update is signed with a private key. The public key is in
  `src-tauri/tauri.conf.json` (`plugins.updater.pubkey`), the private one only in the
  secret `TAURI_SIGNING_PRIVATE_KEY` (no password) of the GitHub environment
  `release`. Only `main` and tags `v*` may use this environment. With
  `requireSignedVersion` the signed version number must match the announced one, so
  nobody can pass off an old version as a new one.
- **Who sees the key:** only the `publish` job of `build.yml`. It compiles nothing:
  it takes the finished app from the `build` job, signs the update with the pinned
  Tauri command line tool (`tauri signer sign --app-version …`), checks the signature
  the way the app does (`.github/scripts/verify-update.sh`, with `openssl`) and
  publishes. It is also the only job that may write to the repository. The `build`
  job, which compiles all crates, gets neither the key nor write access. If the key
  ever gets a password, add it as the secret `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` in
  the same environment.
- **Files:** the `build` job packs the app as the update (`VolMix.app.tar.gz`, a
  folder `VolMix.app` inside, as `tauri build` would make it) and checks it by
  unpacking it the way the app does during an update. `publish` adds it as
  `VolMix_aarch64.app.tar.gz`, together with `latest.json` (version, address,
  signature), to every release and to the test version. Without the secret only the
  `.dmg` is published (with a warning in the run). Official releases are built
  without the Rust cache, from source only.
- **Channels:** official versions come from `releases/latest/download/latest.json`,
  test versions from `releases/download/snapshot/latest.json`. With "Auch
  Testversionen" (also test versions) the app asks both and takes the newer one.
- **Install only right before the restart:** a downloaded update stays in memory and
  replaces the app on disk only immediately before VolMix restarts (with "Install
  right away" as soon as `may_restart` allows it). A VolMix that keeps running after
  its app bundle was replaced got only silence from new process taps (seen on macOS
  26.6, most likely because macOS checks the running ad-hoc signed code against the
  replaced files), so the app it routes went quiet until VolMix restarted. The log shows `routing receives only silence` when a routed
  app plays but nothing arrives.
- **Lost key:** create a new key pair, put the public key into `tauri.conf.json` and
  the private one into the secret. Versions that are already installed then have to
  be updated by hand once.
