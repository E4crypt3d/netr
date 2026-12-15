# Netr

Per-interface network speed right where you already look: the Windows system
tray, the macOS menu bar, or the GNOME top bar.

Netr is native on every platform. No Electron, no WebView, no shared GUI
framework, and no background service. Each platform gets a small, fast app that
does one job well.

## Features

- Live download and upload rates for every active network interface.
- Link type detection for Wi-Fi, Ethernet, and VPN connections.
- A popup with current totals, a 60-second traffic graph, and one row per
  interface showing its kind, link state, and rates.
- An honest `Offline` state when no interface can reach the network, instead of
  a stale zero.
- Automatic primary interface selection: VPN when one is up, then Wi-Fi, then
  Ethernet.
- Rates clamp at zero when a counter resets, so traffic never flashes a
  negative number.
- Lightweight native UI on all three platforms.

| Platform | Requirements | UI |
|---|---|---|
| Windows 10/11 | x86_64 or ARM64 | System tray icon and popup |
| macOS | Ventura or later | Menu bar item and popover |
| GNOME | GNOME Shell 45 to 50 | Top bar indicator and popup |

## Install

### GNOME Shell

Install the extension directly from the terminal with `curl`:

```bash
curl -fL -o /tmp/netr@e4crypt3d.github.io.shell-extension.zip \
  https://github.com/E4crypt3d/netr/releases/latest/download/netr@e4crypt3d.github.io.shell-extension.zip && \
gnome-extensions install --force /tmp/netr@e4crypt3d.github.io.shell-extension.zip
```

Log out and back in (required on Wayland), then turn it on:

```bash
gnome-extensions enable netr@e4crypt3d.github.io
```

On X11 you can skip the logout by pressing `Alt+F2`, typing `r`, and pressing
`Enter` to reload GNOME Shell.

If the `gnome-extensions` command is not available, install the `gnome-shell`
package for your distribution.

### Windows 10/11

1. Download the binary for your PC from the
   [Releases page](https://github.com/E4crypt3d/netr/releases):
   - `netr-windows-x86_64.exe` for most PCs.
   - `netr-windows-aarch64.exe` for ARM64 devices.
2. Run the `.exe`. There is no installer and no admin prompt.

Netr appears in the notification area. Right-click the tray icon to enable
**Start with Windows** or to exit.

Windows SmartScreen may warn that the binary is unsigned. Choose **More info**
and then **Run anyway**.

### macOS

1. Download `netr-macos-universal` from the
   [Releases page](https://github.com/E4crypt3d/netr/releases). It runs on both
   Apple Silicon and Intel Macs.
2. Make it executable and run it:

```bash
chmod +x netr-macos-universal
./netr-macos-universal
```

Netr appears in the menu bar. Click the item to open its popup, and press `Cmd+Q`
to quit.

If macOS says the app cannot be opened because it is from an unidentified
developer, clear the quarantine flag first:

```bash
xattr -d com.apple.quarantine netr-macos-universal
```

## Using Netr

- The panel, tray, or menu bar shows the current download and upload rates with
  a link-state icon. When nothing can reach the network it shows `Offline`.
- Open the popup to see download and upload totals, a 60-second traffic graph,
  and per-interface rows. Each row shows the interface kind (Wi-Fi, Ethernet, or
  VPN), its link state, and its current rates.
- On Windows, left-click the tray icon to toggle the popup and right-click for
  the menu. On macOS, click the menu bar item to toggle the popover. On GNOME,
  click the top bar indicator.

### GNOME extension settings

The extension exposes a few options through GNOME's settings schema if you want
to tune it. For example, to show rates in bits per second or hide rates in the
top bar:

```bash
gsettings --schemadir ~/.local/share/gnome-shell/extensions/netr@e4crypt3d.github.io/schemas \
  set org.gnome.shell.extensions.netr use-bits true
gsettings --schemadir ~/.local/share/gnome-shell/extensions/netr@e4crypt3d.github.io/schemas \
  set org.gnome.shell.extensions.netr show-panel-rates false
```

Available keys are `interval` (1 to 10 seconds, default 1), `use-bits` (default
false), `show-panel-rates` (default true), `show-inactive` (default false), and
`history-seconds` (30 to 300, default 60).

## Uninstall

- **Windows:** exit Netr from the tray menu, turn off **Start with Windows** if
  it is enabled, and delete the `.exe`.
- **macOS:** quit Netr with `Cmd+Q` and delete the binary.
- **GNOME:** disable and remove the extension:

  ```bash
  gnome-extensions disable netr@e4crypt3d.github.io
  rm -rf ~/.local/share/gnome-shell/extensions/netr@e4crypt3d.github.io
  ```

## Build from source

Each platform is a self-contained tree with its own build:

```bash
# Windows (Rust, Win32)
cargo build --release --manifest-path windows/Cargo.toml

# macOS (Rust, AppKit)
cargo build --release --manifest-path macos/Cargo.toml

# GNOME (GJS)
gjs -m gnome/tests/sampler.test.js
./gnome/install.sh
```

The sampling math in both Rust crates has no platform dependency, so you can run
its tests anywhere:

```bash
cargo test --lib --manifest-path windows/Cargo.toml
cargo test --lib --manifest-path macos/Cargo.toml
```

## Project layout

```
windows/          Rust crate for the Windows tray app
macos/            Rust crate for the macOS menu bar app
gnome/            GNOME Shell extension in GJS
packaging/        Homebrew cask and winget manifest helpers
.github/workflows Unified release workflow and macOS PR check
```

## License

MIT. See [LICENSE](LICENSE).
