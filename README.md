<div align="center">
  <img src="assets/stow-logo.svg" alt="Stow Logo" width="88" height="88" />
  <h1>Stow</h1>
  <p><strong>Ultra-lightweight, native floating Drag-and-Drop Shelf for Windows 11 — written in pure Rust.</strong></p>

  <p>
    <a href="https://github.com/Michalogene/stow/actions/workflows/ci.yml"><img src="https://github.com/Michalogene/stow/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/Michalogene/stow/releases/latest"><img src="https://img.shields.io/github/v/release/Michalogene/stow?color=0078D6" alt="Latest Release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT License" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%2011%20%7C%2010-0078D6.svg" alt="Windows 11 | 10" />
    <img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Direct2D-orange.svg" alt="Rust + Direct2D" />
    <img src="https://img.shields.io/badge/binary-~2.0%20MB-brightgreen.svg" alt="Single Binary ~2.0 MB" />
    <img src="https://img.shields.io/badge/hidden%20RAM-~0.42%20MB-brightgreen.svg" alt="~0.42 MB RAM hidden" />
    <img src="https://img.shields.io/badge/telemetry-0%25%20offline-success.svg" alt="100% Offline" />
  </p>

  <p>
    <a href="#download--install">Download</a> •
    <a href="#features">Features</a> •
    <a href="#usage--shortcuts">Usage</a> •
    <a href="#cli--ipc">CLI</a> •
    <a href="#build-from-source">Build</a> •
    <a href="#privacy--security">Privacy</a>
  </p>

  <img src="assets/stow-social-preview.png" alt="Stow — Native floating drag-and-drop shelf for Windows 11" width="760" />
</div>

---

Drag files, folders, images, or text snippets from any app, **shake your mouse while dragging** (or press your global shortcut), and drop them onto a frosted-glass floating capsule right next to your cursor — **without ever stealing window focus**. Paste directly from the clipboard (files, `Win+Shift+S` screenshots, or text), reorder items, tuck the capsule neatly onto a screen edge, drag individual items or the entire stack straight back out into Explorer, Chrome, Discord, Slack, or VS Code, or run 100% offline quick actions in place.

---

## Download & Install

### Option 1 — Portable Download (Recommended)

1. Open the [**Latest Release**](https://github.com/Michalogene/stow/releases/latest) on GitHub.
2. Download **`stow.exe`** (standalone portable Windows x64 binary, ~2.0 MB) or the portable archive (**`stow-v0.2.1-windows-x86_64.zip`** / **`stow-v0.2.1-windows-aarch64.zip`**).
3. Double-click **`stow.exe`** — no installer, no admin privileges, no WebView2 or runtime dependencies.
4. *(Optional)* Click the gear icon (**⚙**) inside the capsule and toggle **Launch at Windows startup**.

### Option 2 — Package Managers (Winget & Scoop)

Ready-to-submit manifest templates for **Winget** and **Scoop** are included in [`packaging/`](packaging/README.md).

> **Note about Windows SmartScreen:** Because Stow is a free, community open-source project without a commercial EV code-signing certificate, Windows SmartScreen may show *"Windows protected your PC"* on first launch. Click **More info → Run anyway**, verify your download against `SHA256SUMS.txt` (`Get-FileHash .\stow.exe -Algorithm SHA256`), or [build directly from source](#build-from-source) in one command.

---

## Features

- **Native Windows 11 Craftsmanship:** Hardware-accelerated **Direct2D + DirectWrite** (`Segoe UI Variable` / `Segoe UI`) over real **DWM Acrylic** (`DWMSBT_TRANSIENTWINDOW` + `DwmExtendFrameIntoClientArea` + `DWMWCP_ROUND`, with automatic solid fallback on Windows 10), top-edge glass specular sheen, live Light/Dark theme sync, and `PerMonitorV2` mixed-DPI sharpness.
- **Zero Focus Theft:** `WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW` + `MA_NOACTIVATE` guarantees Stow never steals focus from your active app, editor, game, or browser.
- **Real Bidirectional OLE Drag-and-Drop:** Full COM `IDropTarget` + `IDropTargetHelper` for drag-in (multi-drive `CF_HDROP`, virtual browser drops via `FILEDESCRIPTORW`/`FILECONTENTS`, bitmaps, Unicode text) and real `IDataObject` + `IDropSource` + `IDragSourceHelper` + `DoDragDrop` for drag-out with native thumbnail drag ghosts.
- **One-Click Clipboard Paste:** Paste staged files, `Win+Shift+S` / clipboard screenshots, or text snippets straight onto the shelf via the header Paste button.
- **Card Management & Organization:** Drag cards via the `⋮⋮` handle to reorder your stack, **double-click** a card to open it, **right-click** for a native context menu (Open, Reveal in Explorer, **Save As…**, Copy path/text, Remove), automatically flag **missing files** removed on disk, and recover in 1 click with **Undo** after clearing or running any quick action.
- **Pin & Edge Tuck:** Pin the capsule so it stays visible while you work across apps, or snap/tuck it cleanly onto the left or right screen edge as a slim floating handle tab that expands on hover/drop.
- **Non-Blocking Shake-to-Summon:** Asynchronous Raw Input (`RIDEV_INPUTSINK`) with calibrated **Gentle / Balanced / Strict** sensitivity presets, Precision Touchpad support, zero `WH_MOUSE_LL` hook stutter, and automatic suppression during fullscreen or borderless games.
- **Free Global Shortcut Recorder:** Record any custom global key combination live inside Settings (plus 1-click preset cycling if a shortcut conflicts with another app).
- **Asynchronous Native Thumbnails & Smooth Scrolling:** Off-thread **WIC** (`IWICImagingFactory`) decoding for images and **Shell** previews/icons (`IShellItemImageFactory` + `SHGetFileInfoW`) in a bounded 64-entry LRU cache, with smooth scroll-wheel navigation for large stacks.
- **Contextual Offline Quick Actions:** Compress to `.zip`, compress/optimize images, convert images to a multi-page **PDF**, batch convert to WebP, losslessly strip EXIF/GPS/XMP metadata, merge PDFs, and copy paths/text — all on a dedicated background thread with a smooth progress bar.
- **Bilingual UI (FR / EN):** Automatic English/French detection from your Windows UI language, with instant live switching in Settings.
- **Ultra-Lean Footprint:** ~1.95 MB single binary, zero per-frame Direct2D brush allocations, 0% idle CPU (purely event-driven, no polling), and **~0.42 MB RAM** once hidden in the System Tray thanks to automatic GPU swapchain release and working-set trimming.

---

## Usage & Shortcuts

| Trigger | Action |
| :--- | :--- |
| **Shake mouse while dragging** | Summons the floating capsule right beside your cursor |
| **Global shortcut** (default `Ctrl+Alt+Space`, customizable via live recorder in **⚙**) | Show or hide the floating capsule |
| **Drop onto capsule** | Stages files, folders, images, or text snippets |
| **Header Paste button** | Stages files, `Win+Shift+S` screenshots, or text from the Windows clipboard |
| **Drag `⋮⋮` grip on a card** | Reorder items smoothly within the shelf |
| **Double-click a card** | Opens the file/folder with its default Windows app (or copies a text snippet) |
| **Right-click a card** | Context menu: Open, Reveal in Explorer, Copy path/text, Remove |
| **Drag a card out** | Native OLE drag-out of that single item (with thumbnail ghost) |
| **Drag `Drag stack (N) →` out** | Native OLE drag-out of all staged items at once |
| **Header Pin button / Edge drag** | Pin the capsule open, or tuck it against the left/right screen edge |
| **Clear → Undo Clear** | Clears the shelf with one-click Undo recovery |
| **Mouse wheel** (when > 6 items) | Scroll smoothly through staged items |
| **Header `⚙` button** | Toggle compact inline Settings (shake, sensitivity, hotkey recorder, auto-hide, startup, FR/EN) |
| **System Tray left-click / right-click** | Toggle visibility / pause shake, clear shelf, startup toggle, quit |

### Contextual Quick Actions

| Action | Shown when | Engine |
| :--- | :--- | :--- |
| **ZIP** | Any staged file or folder | Pure-Rust deflate archive (`zip`) |
| **Compress** | 1+ staged images | Local image optimization & resize (`image`) |
| **→ PDF** | 1+ staged images | Converts 1+ images into a multi-page PDF (`image` + `lopdf`) |
| **WebP / → PNG** | 1+ staged images (shows `→ PNG` for `.webp` files) | Batch WebP / PNG conversion (`image`) |
| **Strip EXIF** | 1+ staged images | Lossless JPEG/PNG/WebP metadata removal (`img-parts`) |
| **Merge PDF** | 2+ staged PDFs | Offline multi-document PDF merge (`lopdf`) |
| **Copy** | Any staged items | Copies file paths or text snippets to the Windows clipboard |

---

## CLI & IPC

Stow enforces a single running instance via a Windows named mutex and exposes a local Named Pipe (`\\.\pipe\stow-shelf-ipc`) so CLI commands route seamlessly to the running capsule:

```powershell
stow                        # Start Stow (or toggle visibility if already running)
stow add report.pdf img.png # Stage one or more files/folders on the shelf
stow text "Meeting at 3pm"  # Stage a plain-text snippet on the shelf
stow toggle                 # Show or hide the floating shelf
stow clear                  # Remove all items from the shelf
stow --help                 # Print CLI help
stow --version              # Print version information
```

---

## Privacy & Security

- **100% Local & Offline:** Zero network dependencies, zero HTTP clients, zero telemetry, zero accounts.
- **Non-Destructive:** Removing items from the shelf never deletes your files on disk; quick actions read original files and write outputs to an isolated per-session `%TEMP%` workspace cleaned automatically on exit.
- **Hardened OLE Materialization:** Virtual filenames dropped from browsers or apps are sanitized against path traversal (`..`, separators, trailing dots, reserved Windows device names) and descriptor buffers are bounds-checked.
- **Minimal Footprint:** Settings are stored atomically in `%APPDATA%\Stow\config.json`. Startup integration uses only the per-user key `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Stow` when explicitly enabled.

See [SECURITY.md](SECURITY.md) for verification and vulnerability disclosure details.

---

## Build from Source

Requires **Windows 10/11** and **Rust 1.80+** (`x86_64-pc-windows-msvc` or `aarch64-pc-windows-msvc`). Zero external C/C++ libraries or Node.js required.

```powershell
git clone https://github.com/Michalogene/stow.git
cd stow
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p stow-app
```

The optimized standalone binary with embedded multi-resolution icon, `PerMonitorV2` manifest, and version metadata is built at `target\release\stow.exe`.

### Workspace Architecture

```text
crates/
├── stow-core      # Platform-agnostic domain: ShelfState, ShakeDetector & ShakePreset,
│                  # contextual QuickAction rules, AppConfig, IpcCommand, TempWorkspace
├── stow-actions   # Local background quick actions (ZIP, WebP, lossless EXIF strip,
│                  # PDF merge) and async ActionWorker thread
├── stow-platform  # OS abstraction traits + isolated Windows Win32/COM/OLE/DWM/WIC/Shell
│                  # interop (OLE DnD, Raw Input, fullscreen suppression, mixed-DPI,
│                  # DWM Acrylic, WIC/Shell thumbnails, Clipboard, Tray, Hotkey, Startup, Pipe)
└── stow-app       # Native Direct2D + DirectWrite floating capsule UI, inline Settings,
                   # FR/EN i18n, Win32 STA event loop, embedded icon/manifest, and CLI (`stow.exe`)
```

---

## Publishing a Release on GitHub

Push a version tag to trigger the automated [Release workflow](.github/workflows/release.yml), which verifies formatting/clippy/tests, builds Windows x64 (and ARM64) binaries, packages portable `.zip` archives + `SHA256SUMS.txt`, and publishes a GitHub Release:

```powershell
git tag v0.1.0
git push origin v0.1.0
```

---

## Contributing & License

Contributions are welcome! Please read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a PR.

Licensed under the **MIT License** — see [LICENSE](LICENSE).
