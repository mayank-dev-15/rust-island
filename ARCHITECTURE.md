# rust-island Architecture Contract

Pure-Rust, zero-bloat Windows Dynamic Island engineered for **~0% idle CPU**, **~0% idle GPU**, and minimal RAM (no Electron, no WebView2, no Tauri, no heavy 3D engine).

## Target Environment (Probed)
- **OS**: Windows 11 Pro 25H2 (Build 26200.9974, 64-bit)
- **Toolchain**: `stable-x86_64-pc-windows-gnu` (`rustc 1.101.0`, `2026-12-22`) pinned via `rust-toolchain.toml`. Note: `stable-x86_64-pc-windows-msvc` (`1.96.0`) is default globally, and VS Build Tools 2022 is installed *without* the VC++ workload (`link.exe` missing), whereas `stable-x86_64-pc-windows-gnu` + MSYS2 `C:\msys64\mingw64\bin` (`gcc 16.1.0`) works out of the box.
- **Reference Hardware**: Intel Core i3-7100 (2C/4T), Intel HD Graphics 630, 1920×1080 @ 60 Hz, 125% DPI (`AppliedDPI = 120`, logical 1536×864)

## Core Design Principles
1. **Zero-idle-CPU event loop (`src/window.rs`)**
   - Main thread blocks in `MsgWaitForMultipleObjectsEx` / `GetMessageW` with **zero polling timers** while settled.
   - A single high-resolution waitable timer (or `SetTimer` killed immediately on settle) is armed **only** while `PhysicsEngine::is_animating()` or an active transient HUD countdown (e.g., volume HUD auto-dismiss, visible stopwatch/timer view) requires frames.
   - All sensor updates arrive via Windows callbacks/hooks or sleeping background threads and push `AppEvent` onto an `mpsc::Sender` followed by `PostMessageW(hwnd, WM_APP_EVENT, 0, 0)`.
2. **Pure-Rust Liquid Glass Rendering (`src/render/`)**
   - Primary surface is a premultiplied BGRA `PixelBuffer` (`0xAARRGGBB` little-endian) rasterized with analytic SDF rounded-rect/squircle math, multi-layered Fresnel specular rim, internal caustic/refraction sheen, subtle procedural oxidized rust-glass grain, album-art tint bleed, and anti-aliased vector icons.
   - Blitted via `UpdateLayeredWindow` onto a `WS_EX_LAYERED` top-most tool window — **zero** DXGI swap-chain VRAM overhead and rock-solid stability on older Intel HD 630 drivers.
   - Crisp typography uses `DirectWrite` + `Direct2D` targeting an `IWICBitmap` (grayscale AA over premultiplied alpha — zero ClearType fringing). Album art decoding uses WIC (zero extra image crates).
   - Optional companion backdrop HWND placed directly behind the pill applies Win11 `ACCENT_ENABLE_ACRYLICBLURBEHIND` clipped via `SetWindowRgn` (rounded rect synced to `RenderResult::backdrop_rect_px` and `backdrop_rgn_radius_px`) for genuine live desktop blur behind the rust-glass material.
3. **Coordinate System & DPI**
   - Process enables **Per-Monitor V2** DPI awareness (`DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`).
   - All `Config` dimensions, offsets, radii, and `PhysicsEngine` targets are in **logical pixels (96 DPI basis)** multiplied by `cfg.layout.scale`.
   - `layout::compute_layout` converts logical values to **physical pixels** via `dpi_scale = monitor.dpi as f32 / 96.0`.
   - `PixelBuffer` coordinates are **window-local physical pixels** `(0..width, 0..height)` including `margin_px` padding around the pill for drop shadows, Fresnel glow, and velocity stretch.
4. **Thread Model**
   - **UI Thread**: Owns `HWND`s, `PhysicsEngine`, `Renderer`, `PixelBuffer`, `TrayController`, message loop. Never blocks on I/O or COM slow paths.
   - **Sensors Workers (`src/sensors/`)**: Event-driven SMTC session listeners, Core Audio `IAudioEndpointVolumeCallback` / `IMMNotificationClient` (COM callbacks), `EVENT_SYSTEM_FOREGROUND` WinEvent hook (on UI thread or sensor thread), adaptive telemetry sampler (completely parked on a `Condvar` when collapsed/idle or disabled).
   - **Config Watcher (`src/ui/`)**: Sleeps on Win32 `FindFirstChangeNotificationW` / `ReadDirectoryChangesW` on config directory (zero polling).
   - **Settings Window (`src/ui/`)**: Native Win32 controls (dark mode titlebar via DWM) — created lazily on demand and destroyed on close (zero idle memory).

## File Ownership Map (Strict Non-Overlapping)

| Path | Owner | Responsibility |
| --- | --- | --- |
| `Cargo.toml` | `@architect` | Locked dependency/feature manifest. Coordinate with `@architect` before editing. |
| `rust-toolchain.toml` | `@architect` | Pins `stable-x86_64-pc-windows-gnu` (MSVC Build Tools lacks `link.exe`). |
| `ARCHITECTURE.md` | `@architect` | This contract. |
| `src/main.rs` | `@architect` | Entry point & module wiring. |
| `src/window.rs` | `@architect` | Win32 layered host window, optional acrylic backdrop companion, DPI, waitable animation timer, message loop, full subsystem wiring. |
| `src/model.rs` | `@architect` | Pure-Rust shared snapshot types, `AppEvent`, `UserCommand`, geometry, `ControlId`, `HitRegion`. |
| `src/config.rs` | `@architect` | Full customizable `Config`, `GlassPreset`, `MaterialParams`, TOML load/save/validate. |
| `src/physics.rs` | `liquid` | `Spring1D`, `MorphSnapshot`, `PhysicsEngine` (critically-damped springs, velocity stretch/squash, hover lift, settle detection). |
| `src/layout.rs` | `liquid` | `IslandTarget`, `ContentSlots`, `LayoutFrame`, mode sizing, multi-monitor placement, hit testing. |
| `src/render/mod.rs` (+ `src/render/*.rs`) | `glass` | `PixelBuffer`, `RenderResult`, `Renderer` (SDF squircle, Fresnel rim, caustics, oxidized rust-glass grain, icons, DirectWrite text, WIC artwork decode). |
| `src/sensors/mod.rs` (+ `src/sensors/*.rs`) | `sensors` | `EventSink`, `SensorHub` (SMTC, Core Audio callbacks, power/battery, adaptive CPU/RAM/network telemetry, fullscreen detection, clipboard listener, timer/stopwatch). |
| `src/ui/mod.rs` (+ `src/ui/*.rs`) | `ui-config` | `TrayController`, `SettingsWindow` (native Win32 dark-mode settings), `ConfigWatcher`, `autostart` registry toggle. |

## Custom Window Messages (`src/window.rs`)
- `WM_APP_EVENT = WM_APP + 1` — drain `mpsc::Receiver<AppEvent>`
- `WM_APP_TRAY  = WM_APP + 2` — forwarded to `TrayController::handle_message`

## Public Module Contracts
- `model.rs` / `config.rs`: Pure Rust, zero Win32 types.
- `physics.rs`: `PhysicsEngine::{new, update_config, set_target, pulse, set_hover, set_pressed, tick, snapshot, is_animating, snap_to_target}`.
- `layout.rs`: `target_for_mode`, `compute_layout`, `compute_window_placement`, `hit_test`.
- `render/mod.rs`: `PixelBuffer::{new, resize, clear, as_bgra_bytes, as_bgra_bytes_mut}`, `Renderer::{new, invalidate, render, backdrop_color_hint}`.
- `sensors/mod.rs`: `EventSink::new / emit`, `SensorHub::{start, update_config, set_telemetry_active, handle_command, poll_power_now, on_clipboard_update, on_power_broadcast, shutdown}`.
- `ui/mod.rs`: `TrayController::{new, handle_message, update_config, shutdown}`, `SettingsWindow::{new, open, is_open, sync_config, close}`, `ConfigWatcher::{start, stop}`, `autostart::{is_enabled, set_enabled}`.
