# What's new

Everything that changed in Netr, newest first.

## 0.4.0 - 19 December 2026

### New

- **Automatic updates, with a tiny manual check and the version in view.**
  All three apps check GitHub for a newer release once a day in the
  background and install it without the user needing to do anything:
  - **GNOME:** checks the latest release, downloads the extension bundle and
    installs it with `gnome-extensions install --force`; the new version loads
    at the next login. A tiny version pill shares the existing header row with
    the title and state badge, so it adds no width or height. Clicking it
    checks immediately and shows `Checking…`, `Up to date`, `Check failed`, or
    the version installed ready for the next login.
  - **Windows:** checks the GitHub release API and downloads the matching
    architecture's `netr-windows-x86_64.exe` or `netr-windows-aarch64.exe` over
    WinHTTP (no new dependencies). A hidden PowerShell helper waits for the old
    process to exit, swaps the exe in place (falling back to
    `%LOCALAPPDATA%\Netr\Netr.exe` when the original folder is not writable)
    and restarts it. The version pill shares the existing popup header row
    between the title and the Online/Offline badge, so the card size does not
    change.
  - **macOS:** checks the release API with the system `curl`, downloads and
    validates the universal `netr-macos-universal` binary (Mach-O magic and
    size), then a detached helper atomically replaces the binary in place (or
    falls back to `~/Applications`), clears quarantine and relaunches. Its
    version pill shares the existing popup header row, so the card size does
    not change.
  - Update checks are rate-limited to once a day, tolerate malformed JSON,
    bad versions, HTTP errors, timeouts, oversized or truncated downloads,
    clock skew, offline runs and unwritable install folders, clean up temp
    files, and show a failed check only when requested manually.
- **Version checking is tested.** `tests/update.test.mjs`, the Rust update
  modules' unit tests on Windows and macOS, and
  `tests/version.test.mjs`/`tests/changelog.test.mjs` cover version comparison,
  release-tag parsing, update scheduling, download URLs, PE/Mach-O validation
  and the version copies across the manifests, metadata, resource file,
  lockfiles and packaging.

### Performance

- The GNOME graph reuses its sample buffers across repaints instead of
  allocating fresh arrays every second, and the Windows popup/taskbar text
  paths reuse a UTF-16 scratch buffer instead of allocating per label. The
  macOS menu bar skips reformatting its panel label when the rate and settings
  have not changed. All rendering, sampling and UI behavior are unchanged.

Builds older than 0.4.0 have no updater yet, so update to 0.4.0 once manually;
every later release arrives automatically.

## 0.3.2 - 15 December 2026

### Changed

- **The Windows taskbar indicator now reads like the taskbar itself.** The
  download and upload rates are stacked one above the other (download on top,
  upload below) instead of running as one long strip, which keeps the
  indicator compact and out of the way of its neighbours. The coloured pill
  background is gone: the link-state icon and the rates sit directly on the
  taskbar in the Windows system UI font at the clock's size and weight, so the
  indicator no longer looks foreign or covers the tray, the battery widget or
  the running-app buttons.
- **The indicator holds one steady width.** The label slot is measured from the
  widest common rate and only ever grows, so the digits ticking over every
  second can no longer make the indicator twitch or shove its neighbours
  around.
- **The taskbar text is smooth again.** It is drawn with ClearType at the
  clock's size and the subpixel channels are averaged back to plain coverage,
  which keeps the smooth glyph outlines without the orange/blue fringe ClearType
  leaves on a transparent surface.
- **The popup's text is crisp ClearType again**, matching the rest of Windows.

### New

- **Stable application identity.** The Windows build now claims the
  `E4crypt3d.Netr` AppUserModelID and registers its display name and icon
  under `HKCU\Software\Classes\AppUserModelId`, so the shell groups the
  pill, the popup and any pinned shortcut under one app instead of an anonymous
  executable.

### Fixed

- **The taskbar indicator is easy to click again.** Windows hit-tests a
  layered window per pixel by alpha, so once the pill's background was removed
  only the glyphs and the icon caught clicks. Every pixel in the indicator now
  carries a floor of one alpha step, which is invisible but makes the whole
  indicator a click target.
- **The taskbar indicator no longer disappears behind the Windows 11
  taskbar.** Explorer's taskbar XAML islands can be raised above a topmost
  window, which left the pill invisible while it still reported itself
  visible. Netr now watches window z-order changes (`EVENT_OBJECT_REORDER`) and
  lifts the pill (and the popup, when open) back above the taskbar as soon as
  the taskbar has covered it, with the 1-second tick as a fallback check.
- **Launching Netr while it is already running now opens the popup.** A second
  copy posts a message to the running instance (opening its card) and exits,
  instead of silently hitting the single-instance mutex and appearing to do
  nothing — which made clicking a pinned shortcut or Start menu entry look
  broken.
- The taskbar indicator is re-docked after an Explorer restart.

## 0.3.1 - 15 December 2026

### Changed

- **Windows UI redrawn at high quality.** The taskbar pill and popup are now
  per-pixel-alpha layered windows with anti-aliased rounded corners (no dark
  corner boxes), a soft drop shadow on the popup, ClearType text, a smoothed
  2x traffic graph, anti-aliased switches, dots and link-state icons, and full
  DPI scaling. Shapes are rasterised by a small pure-Rust canvas; the static
  shadow/card background is cached once per scale so a repaint copies the base
  and only redraws the dynamic parts.

### Fixed

- Windows no longer lists Windows' auto-created pseudo-adapters (Wi-Fi Direct
  and hosted-network "Local Area Connection*" virtual adapters, WAN miniports,
  debug/loopback adapters, filter interfaces and Teredo/ISATAP/6to4 tunnels),
  and an interface only counts as up when it actually has carrier and is not
  paused/unauthenticated/low-power, so the interface list no longer fills up
  with phantom connections when "List down interfaces" is off.
- The taskbar indicator now updates its link-state icon when the active path
  changes between Wi-Fi, Ethernet, VPN and offline even if the rates did not
  change; more VPN adapter names are recognised as VPN links.
- **Start with Windows** is now a switch in the popup as well as the
  right-click menu; the context menu commands are handled by the window
  procedure so they actually run (including during the menu's modal loop).
  Turning it off deletes the `HKCU\...\Run` value and clears any
  `StartupApproved` state, and launching an updated copy rewrites the startup
  entry to the new executable automatically.
- Fixed the taskbar indicator vanishing while Netr keeps running in the
  background: the fragile taskbar/screen rectangle visibility check was
  removed, so the pill is only hidden if Explorer's taskbar window itself is
  hidden. The popup now hides via a posted message instead of synchronously
  inside `WM_ACTIVATE` and activates normally on click.

## 0.3.0 - 15 December 2026

### New

- **GNOME-style taskbar indicator on Windows.** The notification-area icon is
  replaced by a rounded pill docked on the taskbar with the link-state icon and
  live download/upload rates, or just the icon when panel rates are hidden.
  Clicking it opens the GNOME-like popup; right-click gives **Start with
  Windows** / **Exit**.
- **Application logo and metadata.** The Windows executable embeds the Netr
  icon (`assets/netr.ico`) and version information with **E4crypt3d** as author
  and company, a product description, comments and MIT copyright, and loads
  the same icon for its windows. The GNOME extension ships the PNG logo and
  the README shows it in the header.
- **Resource build step.** `windows/build.rs` compiles `windows/netr.rc` with
  `windres` (GNU) or `rc.exe` (MSVC/Windows SDK) without adding a crate
  dependency.

### Changed

- The Windows binary now uses the GUI subsystem, so it never opens a console
  window.
- The taskbar indicator follows the taskbar's light/dark theme, hides with the
  taskbar, caches its label (no formatting or allocation when unchanged) and
  only repaints when the icon or text changes.
- The Windows preview/benchmark modes now render and time the taskbar indicator
  alongside the popup; the old tray-icon renderer and icon preview example were
  removed.
- Cargo package metadata lists E4crypt3d as author with updated descriptions;
  the winget description now reflects the taskbar indicator.

### Fixed

- Taskbar indicator right-click menu now uses the indicator window as owner,
  and repositioning also runs on `WM_DISPLAYCHANGE` in addition to
  `WM_SETTINGCHANGE` and Explorer restarts.
- README and screenshots updated for the taskbar indicator and logo.

## 0.2.0 - 15 December 2026

### New

- **Live speeds inside the Windows tray icon.** The notification-area icon now
  renders download and upload rates directly as compact two-line glyphs
  (green download on top, blue upload below, red `OFF` when offline), so the
  speed is visible without clicking. Values use a 4-character compact format
  (`918K`, `1.8M`, `150M`) and scale crisply from 16 px to 32 px at higher DPI.
- **Link-state icon on macOS.** The menu bar item now shows an SF Symbol for
  Wi-Fi, Ethernet, VPN or offline beside the live rates.
- **Consistent UI across platforms, modelled on GNOME.** The Windows popup and
  macOS popover now match the GNOME extension: Online/Offline badge, Download
  and Upload columns with a session line, 60-second graph with peak legend,
  interface list (up to six rows, down links optional) and the same three
  switches — bits per second, panel rates, and list down interfaces. Windows
  persists them in `HKCU\Software\Netr`; macOS uses `NSUserDefaults`. macOS also
  gains a right-click **Start at Login** / **Quit Netr** menu.
- **README screenshots** for GNOME Shell, Windows 11 and macOS.
- **Tray icon preview and benchmark tooling:** the `icon_preview` example
  renders layout candidates at 16/20/24/32 px; the Windows binary gains
  `--icon-bench` for the full render-to-HICON update path, and `--preview`
  also writes the tray icon for online and offline states.

### Changed

- Windows now samples and refreshes once per second (matching the GNOME
  extension's default interval) with one timer, replacing the separate
  5-second tray timer and popup timer that also double-sampled while the popup
  was open.
- Panel text formatting is shared through `panel_text`, so GNOME, Windows and
  macOS show the same `↓ …  ↑ …` and `Offline` labels.
- The Windows tray icon follows the taskbar's light/dark theme using the GNOME
  light and dark palettes.
- GNOME reuses a single `TextDecoder` when reading sysfs and `/proc/net/dev`.

### Fixed

- Rate calculation rejects NaN, infinite and non-positive elapsed intervals and
  uses a linear sorted merge instead of O(n²) interface lookups; non-finite or
  negative rates can no longer render as `NaN` or `inf`.
- Windows tray updates reuse one DIB/DC/mask, use a zeroed icon mask, destroy a
  replaced HICON only after the shell accepts the new icon, and retry after a
  failed update. Early-return startup paths now close the instance mutex.
- macOS keeps its 1-second timer running in common run-loop modes so rates keep
  updating while menus or the popover are tracking events; `getifaddrs` no
  longer allocates strings for duplicate address rows.
- Added regression tests for ring-buffer peaks after wrap, non-finite elapsed
  values, sorted/unsorted rate matching, panel formatting and tray icon states.

## 0.1.0 - 15 December 2026

### New

- **Netr 0.1.0, the first release.** One small, native network monitor for all
  three desktop platforms:
  - **Windows 10/11:** a native Win32 tray app written in Rust, with a GDI
    popup, per-interface rates, a 60-second traffic graph and a tray menu for
    **Start with Windows** and **Exit**.
  - **macOS:** a native AppKit menu bar app written in Rust with objc2, with a
    status item, a popover card and per-interface rates.
  - **GNOME Shell 45 to 50:** a GJS extension that lives in the top bar and
    opens a popup with live totals, a traffic graph and an interface list.
- **Per-interface sampling.** Download and upload rates are calculated from
  each interface's cumulative byte counters, clamped at zero so a counter reset
  never flashes a negative rate.
- **Link type detection.** Interfaces are labelled as Wi-Fi, Ethernet, VPN or
  Other from the operating system's own metadata.
- **Honest offline state.** The panel says `Offline` and the popup says
  `No network connection` when nothing can leave the host, instead of showing a
  stale zero.
- **Smart primary interface.** Netr picks a VPN when one is up, then Wi-Fi, then
  Ethernet.
- **60-second history graph.** A ring buffer keeps the last minute of traffic
  for the popup graph.
- **No shared runtime.** Nothing is shared at build time: each platform is a
  self-contained tree with its own build, tests and release artifacts.
