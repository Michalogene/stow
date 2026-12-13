# Security Policy

## Privacy & Local-Only Architecture

Stow is designed from the ground up to minimize attack surface and guarantee privacy:

- **100% Offline:** Zero network dependencies, zero sockets, zero telemetry, zero automatic cloud uploads.
- **Least Privilege:** Runs strictly in standard user context (no administrator elevation required).
- **Safe File Handling:** Local quick actions read original files without mutating them in place and write artifacts exclusively into Stow's isolated per-session temporary directory (`%TEMP%\stow-session-*`).
- **Sanitized Drop Materialization:** Virtual filenames received over OLE drag-and-drop are sanitized to prevent path traversal (`..`, drive prefixes, directory separators, trailing dots, Windows reserved device names, and invalid characters), and `FILEGROUPDESCRIPTORW` counts are bounds-checked against the `HGLOBAL` allocation size.

## Verifying Downloads

Every official [GitHub Release](https://github.com/Michalogene/stow/releases/latest) ships with a `SHA256SUMS.txt` file. Verify `stow.exe` in PowerShell:

```powershell
Get-FileHash .\stow.exe -Algorithm SHA256
```

## Reporting a Vulnerability

If you discover a security issue (such as unsafe COM handling, path traversal, or privilege escalation), please report it privately via [**GitHub Security Advisories**](https://github.com/Michalogene/stow/security/advisories/new) ("Report a vulnerability" in the repository's **Security** tab) rather than opening a public issue. We aim to acknowledge reports within 48 hours.
