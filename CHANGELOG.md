# Changelog

All notable changes to **Stow** are documented in this file.

The format is inspired by [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-13

### Added
- **Native Windows 11 UI:** Hardware-accelerated Direct2D + DirectWrite (`Segoe UI Variable` / `Segoe UI`) over native DWM Acrylic (`DWMSBT_TRANSIENTWINDOW`) with Windows 10 solid fallback, top-edge glass specular highlight, live Light/Dark theme sync, and `PerMonitorV2` mixed-DPI scaling.
- **Zero-Focus Floating Capsule:** `WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW` with `MA_NOACTIVATE`, interactive hand/move cursors, wheel scrolling for large stacks, and auto-expiring color-coded status toasts.
- **Real Bidirectional OLE Drag-and-Drop:** Full `IDropTarget` + `IDropTargetHelper` (drag-in for multi-drive files, folders, virtual web drops with hardened filename sanitization, bitmaps, and Unicode text) and `IDataObject` + `IDropSource` + `IDragSourceHelper` + `DoDragDrop` (drag-out with native thumbnail ghost bitmaps).
- **Clipboard Paste Button:** One-click staging directly from the Windows clipboard for copied files, `Win+Shift+S` / raw screenshots, and plain text snippets.
- **Card Management, Pin & Edge Tuck:** Drag-to-reorder cards via the `⋮⋮` grip handle, double-click to open, right-click per-card context menu (Open, Reveal in Explorer, Copy path/text, Remove), automatic missing-on-disk detection, Undo Clear recovery, Pin toggle, and Edge Tuck snapping to screen edges.
- **Asynchronous Shake-to-Summon:** Non-blocking Raw Input (`RIDEV_INPUTSINK`) with `Gentle` / `Balanced` / `Strict` presets, Precision Touchpad support, and automatic fullscreen game suppression.
- **Native WIC & Shell Thumbnails:** Off-thread WIC image decoding and Shell preview/icon extraction (`IShellItemImageFactory` + `SHGetFileInfoW`) with bounded 64-entry LRU cache.
- **Local Contextual Quick Actions:** Background worker for `.zip` compression, batch WebP conversion, lossless EXIF/GPS/XMP stripping, multi-PDF merging, and clipboard copy.
- **Free Global Shortcut Recorder & Bilingual i18n:** Live custom global hotkey recorder inside Settings (with preset cycling fallback), automatic French/English localization (`Auto` / `EN` / `FR`), Windows startup `HKCU` integration, System Tray menu, single-instance Named Pipe IPC, CLI (`add`, `text`, `toggle`, `clear`), and embedded multi-resolution `.exe` icon + version metadata.
- **Ultra-Low Footprint:** ~1.95 MB single binary, zero per-frame Direct2D brush allocations, 0% idle CPU, and ~0.42 MB RAM when hidden in the System Tray via automatic GPU swapchain/texture release and working-set trimming.
- **Distribution & Packaging:** GitHub Actions CI & Release workflows (x64 + ARM64 portable archives + `SHA256SUMS.txt`) and ready-to-use Winget & Scoop manifest templates under `packaging/`.

[0.1.0]: https://github.com/Michalogene/stow/releases/tag/v0.1.0
