# What's new

Everything that changed in Netr, newest first.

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
