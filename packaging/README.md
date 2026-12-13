# Packaging & Distribution Manifests

This directory contains ready-to-use package manager manifests for **Winget** (`microsoft/winget-pkgs`) and **Scoop** (`ScoopInstaller/Extras` or a custom bucket).

## Updating Checksums After a GitHub Release

Every tagged GitHub Release (`vX.Y.Z`) automatically publishes `SHA256SUMS.txt` at:

```text
https://github.com/Michalogene/stow/releases/download/vX.Y.Z/SHA256SUMS.txt
```

1. Download `SHA256SUMS.txt` from the release page (or inspect it via `gh release download vX.Y.Z -p SHA256SUMS.txt`).
2. Replace the `<SHA256_WINDOWS_X86_64_ZIP>` and `<SHA256_WINDOWS_AARCH64_ZIP>` placeholders in:
   - `packaging/winget/Michalogene.Stow.installer.yaml` (Winget expects **UPPERCASE** 64-char hex SHA256 hashes)
   - `packaging/scoop/stow.json` (Scoop expects **lowercase** 64-char hex SHA256 hashes)

---

## Submitting to Winget (`microsoft/winget-pkgs`)

1. Validate the three YAML manifests locally with `winget`:
   ```powershell
   winget validate --manifest .\packaging\winget
   ```
2. Test installation locally (requires enabling local manifest installs once via `winget settings --enable LocalManifestFiles`):
   ```powershell
   winget install --manifest .\packaging\winget
   ```
3. Fork [`microsoft/winget-pkgs`](https://github.com/microsoft/winget-pkgs) and copy the three files to:
   ```text
   manifests/m/Michalogene/Stow/0.1.0/
   ├── Michalogene.Stow.yaml
   ├── Michalogene.Stow.installer.yaml
   └── Michalogene.Stow.locale.en-US.yaml
   ```
4. Open a pull request (or use [`wingetcreate`](https://github.com/microsoft/winget-create) to submit automatically).

---

## Submitting to Scoop

### Option A — Personal Bucket (Instant)
Create a repository named `scoop-stow` (or `scoop-bucket`), place `packaging/scoop/stow.json` inside `bucket/stow.json`, and users can install immediately:

```powershell
scoop bucket add michalogene https://github.com/Michalogene/scoop-bucket
scoop install michalogene/stow
```

### Option B — Official `ScoopInstaller/Extras`
1. Validate the manifest with Scoop's built-in checks:
   ```powershell
   scoop install .\packaging\scoop\stow.json
   stow --version
   scoop uninstall stow
   ```
2. Fork [`ScoopInstaller/Extras`](https://github.com/ScoopInstaller/Extras), add `bucket/stow.json`, and open a pull request.
