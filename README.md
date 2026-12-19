<p align="center">
  <img src="assets/netr-gnome-128.png" alt="Netr logo" width="112"><br>
  <strong>Netr</strong><br>
  <sub>Per-interface network speed for your desktop, native on every platform.</sub><br>
  <sub>by E4crypt3d</sub>
</p>

<p align="center">
  <a href="https://github.com/E4crypt3d/netr/releases/latest"><img src="https://img.shields.io/github/v/release/E4crypt3d/netr?style=for-the-badge&label=release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/E4crypt3d/netr?style=for-the-badge" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20GNOME-3b82f6?style=for-the-badge" alt="Windows, macOS and GNOME">
  <img src="https://img.shields.io/badge/stack-Rust%20%2B%20GJS-8b5cf6?style=for-the-badge" alt="Rust and GJS">
</p>

<p align="center">
  <a href="#install"><b>Install</b></a> &nbsp;·&nbsp;
  <a href="#what-you-get"><b>Features</b></a> &nbsp;·&nbsp;
  <a href="#using-netr"><b>Usage</b></a> &nbsp;·&nbsp;
  <a href="#gnome-extension-settings"><b>Settings</b></a> &nbsp;·&nbsp;
  <a href="#build-from-source"><b>Build</b></a> &nbsp;·&nbsp;
  <a href="CHANGELOG.md"><b>Changelog</b></a>
</p>

---

Netr puts live download and upload rates on your Windows taskbar, your macOS
menu bar, or your GNOME top bar, with a clean popup that breaks traffic down
per interface. It is written natively for every platform: no Electron, no
WebView, no shared GUI framework and no background service.

## Screenshots

**GNOME Shell** — rates in the top bar, details in the popup:

![Netr on GNOME Shell](docs/screenshots/gnome.png)

**Windows 11** — rates stacked on the taskbar indicator, popup on click:

![Netr on Windows 11](docs/screenshots/windows.png)

**macOS** — link-state icon and rates in the menu bar, popover on click:

![Netr on macOS](docs/screenshots/macos.png)

## What you get

| | |
|---|---|
| **Speed at a glance** | Live rates without opening anything: GNOME top bar, a taskbar indicator on Windows, and in the macOS menu bar. |
| **Per-interface rates** | Live download and upload speeds for every active network interface. |
| **Link type detection** | Wi-Fi, Ethernet and VPN interfaces are labelled automatically. |
| **Honest offline state** | Shows `Offline` when nothing can reach the network instead of a stale zero. |
| **Traffic history** | A 60-second graph of recent download and upload activity. |
| **Smart primary link** | Picks VPN when one is up, then Wi-Fi, then Ethernet. |
| **No negative spikes** | Rates clamp at zero when an interface counter resets. |
| **Native on every platform** | Win32 + GDI on Windows, AppKit via objc2 on macOS, GJS on GNOME. |
| **Tiny and fast** | Each platform is a self-contained tree with no shared runtime. |
| **Updates itself** | A tiny clickable version pill in the existing popup header row checks for updates daily in the background and installs them silently (see [Updates](#updates)). |

### Supported platforms

| Platform | Version | UI | Download |
|---|---|---|---|
| **GNOME** | GNOME Shell 45 to 50 | Top bar indicator and popup | `.shell-extension.zip` |
| **Windows** | 10/11, x86_64 or ARM64 | Taskbar indicator and popup | `.exe` (portable) |
| **macOS** | Ventura or later, Apple Silicon or Intel | Menu bar item and popover | Universal binary |

## Install

### GNOME Shell

Install the extension straight from the terminal with `curl`:

```bash
curl -fL -o /tmp/netr@e4crypt3d.github.io.shell-extension.zip \
  "https://github.com/E4crypt3d/netr/releases/latest/download/netr@e4crypt3d.github.io.shell-extension.zip" \
  && gnome-extensions install --force /tmp/netr@e4crypt3d.github.io.shell-extension.zip
```

Then **log out and back in** (GNOME only scans extensions at login), and turn
it on:

```bash
gnome-extensions enable netr@e4crypt3d.github.io
```

On X11 you can reload instead by pressing `Alt+F2`, typing `r` and pressing
`Enter`.

Requirements: GNOME Shell 45 to 50 with `gnome-extensions` and
`glib-compile-schemas` (part of the `gnome-shell` and `glib2` packages on most
distributions).

Installed copies also update themselves: once a day the extension checks
GitHub, downloads the newer release bundle and installs it with
`gnome-extensions install --force`; the next login runs the new version.
Click the tiny version pill in the popup header row to check immediately.

### Windows 10/11

1. Open the [latest release](https://github.com/E4crypt3d/netr/releases/latest).
2. Download the binary for your PC:
   - `netr-windows-x86_64.exe` for most PCs.
   - `netr-windows-aarch64.exe` for ARM64 devices.
3. Run the `.exe`. There is no installer and no admin prompt.

Netr appears on the taskbar as a link-state icon with the live download and
upload rates stacked beside it, drawn in the Windows system UI font at the same
size as the clock, so it reads as part of the taskbar rather than a widget on
top of it. You can read the speed without clicking, and it never opens a
console window. Left-click the indicator for the popup, which has a
**Start with Windows** switch; right-click for **Start with Windows** or
**Exit** as well.

To keep a launcher on the taskbar, right-click `netr-windows-x86_64.exe` and
choose **Pin to taskbar** — starting Netr from that pin while it is already
running opens the popup instead of starting a second copy.

The native app checks GitHub once a day and updates itself silently through a
hidden PowerShell helper that waits for the old process to exit, replaces the
exe (or installs to `%LOCALAPPDATA%\Netr\Netr.exe` when the original folder is
not writable) and relaunches. Click the tiny version pill in the popup header
row to check immediately.

> **SmartScreen warning?** The binary is unsigned, so Windows may show a
> warning. Choose **More info**, then **Run anyway**.

### macOS

1. Open the [latest release](https://github.com/E4crypt3d/netr/releases/latest).
2. Download `netr-macos-universal` (Apple Silicon and Intel).
3. Make it executable and run it:

```bash
chmod +x netr-macos-universal
./netr-macos-universal
```

Netr appears in the menu bar with a link-state icon and the live download and
upload rates. Click the item to open the popover, right-click for **Start at
Login** and **Quit Netr**, and press `Cmd+Q` to quit. The popover has the same
three switches as the GNOME extension.

> **Blocked by Gatekeeper?** If macOS refuses to open the unsigned binary,
> clear the quarantine flag first:

```bash
xattr -d com.apple.quarantine netr-macos-universal
```

The app checks GitHub once a day and updates itself: it downloads and
validates the universal binary first, then a detached helper atomically replaces
it in place (falling back to `~/Applications` when the current location is not
writable), clears quarantine and relaunches. Click the tiny version pill in the
popup header row to check immediately.

### Direct download table

All artifacts are attached to every release:

| Asset | Platform | Notes |
|---|---|---|
| `netr@e4crypt3d.github.io.shell-extension.zip` | GNOME 45 to 50 | Install with `gnome-extensions install --force` |
| `netr-windows-x86_64.exe` | Windows x86_64 | Portable, no installer |
| `netr-windows-aarch64.exe` | Windows ARM64 | Portable, no installer |
| `netr-windows.zip` | Windows | Both Windows binaries in one archive |
| `netr-macos-universal` | macOS | Universal binary, Apple Silicon + Intel |
| `netr-macos-arm64` | macOS | Apple Silicon only |
| `netr-macos-x86_64` | macOS | Intel only |
| `netr-macos.zip` | macOS | All three macOS binaries in one archive |

## Updates

All builds check the GitHub release API once a day and update themselves with
no user action required. Builds older than 0.4.0 do not have the updater yet,
so each user updates to 0.4.0 once by hand (or installs it fresh); every later
release arrives automatically. The check is rate-limited by a stored timestamp
(GSettings for GNOME, `HKCU\Software\Netr\LastUpdateCheck` for Windows,
`NSUserDefaults` for macOS), runs in the background, and treats errors, offline
runs, malformed JSON, invalid tags, bad or oversized downloads and clock skew
as retry-after-a-day failures rather than breaking the network monitor.

The tiny version/update pill lives in an existing popup header row so the
menu/card keeps its original width and height. Clicking it performs an immediate
check. GNOME downloads and installs the extension bundle with
`gnome-extensions install --force`; Windows downloads and validates the
architecture-matched PE executable over WinHTTP and swaps it with the hidden
helper; macOS downloads and validates the universal Mach-O binary with `curl`
and swaps it atomically with the detached helper.

## Using Netr

- The panel, taskbar or menu bar shows the current download and upload rates
  with a link-state icon. On Windows the two rates are stacked (download over
  upload) next to the icon, in the taskbar's own font and size, and the
  indicator keeps a steady width so the changing digits never make it twitch.
  When nothing can reach the network it shows `Offline`.
- Open the popup to see download and upload totals, a 60-second traffic graph,
  and one row per interface. Each row shows the interface kind (Wi-Fi, Ethernet
  or VPN), its link state and its current rates.
- Every popup has the same three switches as the GNOME extension: **Show rates
  in bits per second**, **Show rates in the panel**, and **List down
  interfaces**. Windows adds a fourth switch, **Start with Windows**, which
  writes or removes the per-user startup entry and refreshes it to the current
  executable after an update. Windows and macOS remember these settings
  between runs.
- **Windows:** left-click the taskbar indicator to toggle the popup, right-click
  for the menu.
- **macOS:** click the menu bar item to toggle the popover, right-click for
  **Start at Login** / **Quit Netr**.
- **GNOME:** click the top bar indicator to open the popup.
- Every popup shows a tiny version pill in the existing header row (so the
  layout does not grow). Click it to check for updates immediately; it shows
  `Checking…`, `Up to date`, `Check failed`, or the version being installed.
  Background checks run silently once a day.

## GNOME extension settings

The extension exposes a few options through GNOME's settings schema. For
example, to show rates in bits per second or hide rates in the top bar:

```bash
gsettings --schemadir ~/.local/share/gnome-shell/extensions/netr@e4crypt3d.github.io/schemas \
  set org.gnome.shell.extensions.netr use-bits true
gsettings --schemadir ~/.local/share/gnome-shell/extensions/netr@e4crypt3d.github.io/schemas \
  set org.gnome.shell.extensions.netr show-panel-rates false
```

| Key | Default | Description |
|---|---|---|
| `interval` | `1` | Sampling interval in seconds (1 to 10). |
| `use-bits` | `false` | Show rates in bits per second instead of bytes per second. |
| `show-panel-rates` | `true` | Show download and upload rates in the top bar. |
| `show-inactive` | `false` | List down interfaces in the popup. |
| `history-seconds` | `60` | Graph history length in seconds (30 to 300). |

## Uninstall

- **Windows:** exit Netr from the taskbar indicator's right-click menu, turn off
  **Start with Windows** first if it is enabled, then delete the `.exe`.
- **macOS:** press `Cmd+Q` to quit, then delete the binary.
- **GNOME:** disable and remove the extension:

```bash
gnome-extensions disable netr@e4crypt3d.github.io
rm -rf ~/.local/share/gnome-shell/extensions/netr@e4crypt3d.github.io
```

## Build from source

Each platform is a self-contained tree with its own build and tests.

**Windows** (Rust, Win32):

```bash
cargo build --release --manifest-path windows/Cargo.toml
cargo test --lib --manifest-path windows/Cargo.toml
# Popup and taskbar-indicator previews plus benchmarks (runnable under wine)
netr.exe --preview netr.bmp
netr.exe --bench 500
```

**macOS** (Rust, AppKit):

```bash
cargo build --release --manifest-path macos/Cargo.toml
cargo test --lib --manifest-path macos/Cargo.toml
```

**GNOME** (GJS):

```bash
gjs -m gnome/tests/sampler.test.js
./gnome/install.sh
```

The sampling math in both Rust crates has no platform dependency, so its tests
run on any OS.

## Project layout

```
windows/          Rust crate for the Windows taskbar app
  src/core.rs     sampling math (rates, state, formatting, history)
  src/net.rs      IP Helper API (GetIfTable2)
  src/settings.rs HKCU settings and update timestamp
  src/startup.rs  HKCU Run key
  src/update.rs   version comparison, release-tag parsing and update scheduling
  src/ui.rs       taskbar indicator, popup window, GDI painting, self-update
macos/            Rust crate for the macOS menu bar app
  src/core.rs     sampling math
  src/net.rs      getifaddrs + NET_RT_IFLIST2 counters
  src/startup.rs  LaunchAgent plist
  src/update.rs   version comparison, release-tag parsing and update scheduling
  src/ui.rs       NSStatusItem, NSPopover, NSBezierPath card, self-update
gnome/            GNOME Shell extension (GJS)
  netr@e4crypt3d.github.io/
    extension.js  panel indicator, popup and update check
    update.js     release-tag parsing and version comparison
    lib/sampler.js  sampling math
    lib/sysfs.js    sysfs + NetworkManager connectivity
  tests/          sampler tests
  install.sh      local install helper
tests/            JS update, version consistency and changelog tests (`npm test`)
packaging/        Homebrew cask and winget manifest helpers
docs/screenshots/ Platform screenshots used in this README
.github/workflows Unified release workflow and macOS PR check
```

## License

MIT. See [LICENSE](LICENSE) and [CHANGELOG.md](CHANGELOG.md) for release notes.
