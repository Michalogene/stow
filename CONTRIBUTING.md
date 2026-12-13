# Contributing to Stow

Thank you for helping make **Stow** faster, cleaner, and more useful for Windows users!

## Development Setup

1. Install **Rust 1.80+** (`x86_64-pc-windows-msvc`) via [rustup](https://rustup.rs/).
2. Clone the repository and run the verification suite:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p stow-app
```

No external C/C++ libraries, Node.js, or WebView toolchains are required.

## Architecture Guidelines

Keep strict separation between the four workspace crates:

- `crates/stow-core`: Pure, platform-agnostic domain logic (`ShelfState`, `ShakeDetector`, `QuickAction` rules, `AppConfig`, `IpcCommand`, `TempWorkspace`). No `windows` crate imports here.
- `crates/stow-actions`: Offline local file transformations (ZIP, WebP, lossless EXIF strip, PDF merge) and background `ActionWorker`.
- `crates/stow-platform`: OS traits and isolated Win32/COM/OLE/DWM/WIC/Shell interop. Every `unsafe` block must include a concise `// SAFETY:` comment explaining the upheld invariant.
- `crates/stow-app`: Direct2D/DirectWrite UI (`src/ui/`), Win32 STA event loop (`src/app.rs`), and CLI entrypoint (`src/main.rs`, `src/cli.rs`).

## Core Invariants (Non-Negotiable)

- **Zero focus theft:** The floating shelf must never steal focus from the user's active window (`WS_EX_NOACTIVATE`, `MA_NOACTIVATE`, `SW_SHOWNOACTIVATE`).
- **Zero blocking input hooks:** Never install `WH_MOUSE_LL`. Shake detection uses asynchronous Raw Input (`RIDEV_INPUTSINK`).
- **Zero network / telemetry:** Do not add HTTP clients, analytics, or background update checks.
- **Zero idle polling:** No background timers or busy loops while idle.

## Pull Request Checklist

- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `cargo test --workspace` passes (with new unit/integration tests for your change)
- [ ] All `unsafe` blocks are minimal and documented with `// SAFETY:` comments
