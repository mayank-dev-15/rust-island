# rust-island

Ultra-lightweight pure-Rust Windows Dynamic Island engineered for **~0% idle CPU**, **~0% idle GPU**, and minimal RAM. No Electron, no WebView2, no Tauri, and no heavy 3D engine.

## Features
- **Pure-Rust Liquid & Rust-Glass SDF Renderer (`src/render/`)**
  - Analytic superellipse/squircle SDF with optional concave top notch fillets for seamless edge attachment.
  - 5 built-in presets: **Rust Glass** (default), **Liquid Obsidian**, **Copper Frost**, **Frosted Clear**, and **Minimal Dark**.
  - Normal-lit double-bevel Fresnel specular rim, oxidized patina blooms, overhead specular ribbon, cursor-tracking caustic sheen, subtle film-grain dithering, and soft drop shadows.
  - Cached DirectWrite grayscale-AA typography (`tnum` tabular numerals, ellipsis truncation), WIC album-art squircle downscaling with ambient color bleed, and subpixel-AA vector icons.
  - Optional Win11 Acrylic blur-behind companion window clipped via `SetWindowRgn`.
- **Analytical Liquid Spring Physics (`src/physics.rs`, `src/layout.rs`)**
  - Closed-form damped harmonic oscillator across underdamped / critically-damped / overdamped regimes (stable across arbitrary `dt` including wake-from-sleep).
  - Area-preserving velocity squash & stretch, directional micro-impulses (volume, track switch, power), rubber-banded pull/drag-to-expand with magnetic snap, and subpixel settle detection (`< 0.04 px`, `< 0.04 px/s`).
  - Per-Monitor V2 DPI scaling, floating pill vs edge-attached notch, multi-monitor selection (primary / cursor / index), anchors, offsets, and scale.
- **Event-Driven Native Windows Integrations (`src/sensors/`)**
  - **SMTC Media** playback, metadata, timeline scrubbing, and album art (event-driven WinRT callbacks).
  - **Core Audio** master volume & mute (`IAudioEndpointVolumeCallback` + `IMMNotificationClient`).
  - **Power / Battery** (`GetSystemPowerStatus` + `WM_POWERBROADCAST`, graceful desktop fallback).
  - **Adaptive Telemetry** (CPU, RAM, network Rx/Tx with 0.00% CPU `Condvar` park when not viewing Telemetry).
  - **Fullscreen Auto-Hide** (`SetWinEventHook` + `SHQueryUserNotificationState`).
  - **Clipboard History** (`WM_CLIPBOARDUPDATE` listener, safe bounded text copy).
  - **Timer / Stopwatch / Launcher** built right into expanded island views.
- **Native Win32 System Tray & Dark-Mode Settings (`src/ui/`)**
  - High-DPI programmatically generated tray icon with rich dark popup menu (presets, layout, FPS cap, modules, monitors, startup toggle).
  - On-demand native Win32 dark-mode Settings window with live instant preview and zero idle memory when closed.
  - Zero-polling TOML config watcher (`FindFirstChangeNotificationW`) + `HKCU\...\Run` auto-start toggle.

## Zero-Idle-CPU Architecture
1. The UI thread sleeps inside `GetMessageW` with **zero polling timers** while settled.
2. The animation timer (`TIMER_ANIM`) is armed **strictly** while `physics.is_animating()`, `physics.should_tick_ambient()`, or an active timer view is running, and killed immediately on settle.
3. All sensors use Windows callbacks/hooks or sleeping background threads waking the UI thread via `PostMessageW(WM_APP_EVENT)`.
4. Telemetry (`GetSystemTimes` / `GlobalMemoryStatusEx` / `GetIfTable2`) blocks silently on a `Condvar` whenever the island is collapsed or showing any other view.
5. `UpdateLayeredWindow` blits a premultiplied BGRA `PixelBuffer` directly—zero DXGI swap-chain VRAM overhead.

## Configuration (`%APPDATA%\rust-island\config.toml`)
Created automatically on first run and hot-reloaded on save (invalid mid-save TOML is safely ignored). Edit through the native Settings window, tray menu, or any text editor.

## Build & Run
This repository pins `stable-x86_64-pc-windows-gnu` via `rust-toolchain.toml` (MSYS2 `C:\msys64\mingw64\bin` provides `dlltool.exe` / `-ldxva2`).

```powershell
$env:PATH = "C:\msys64\mingw64\bin;$env:PATH"
cargo test
cargo build --release
.\target\release\rust-island.exe
```

### CLI Options
- `--settings` — open the native Settings window immediately (or on the running instance).
- `--reset` — reset `config.toml` to defaults before launch.
- `--render-previews [DIR]` — render headless BMP previews of presets/modes and exit (default `target/render_previews`).
- `--help` — show CLI usage.
