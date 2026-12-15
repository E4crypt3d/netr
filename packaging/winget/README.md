# winget manifest

Netr ships as a **portable** installer: the release asset is a single `.exe`
and winget links it into the user's PATH, so there is no installer and no
admin rights.

## Layout

The `microsoft/winget-pkgs` repository requires this exact folder structure:

```
manifests / letter / publisher / application / version
```

For Netr that is:

```
manifests/e/E4crypt3d/Netr/<version>/
  E4crypt3d.Netr.yaml
  E4crypt3d.Netr.installer.yaml
  E4crypt3d.Netr.locale.en-US.yaml
```

The letter is the first character of the publisher, lowercased (`e`).

## Files

- `E4crypt3d.Netr.yaml` - version manifest: `PackageIdentifier`,
  `PackageVersion`, `DefaultLocale`, `ManifestType: version`.
- `E4crypt3d.Netr.installer.yaml` - `InstallerType: portable`, one entry per
  architecture (`x64`, `arm64`) with `InstallerUrl` and `InstallerSha256`.
- `E4crypt3d.Netr.locale.en-US.yaml` - publisher, name, license, description.

## Submitting

1. Build the release binaries (the Windows workflow does this).
2. Fill the manifest from the built artifacts:

   ```bash
   python3 packaging/winget/generate.py \
     --version 0.1.0 \
     --x64 dist/netr-windows-x86_64.exe \
     --arm64 dist/netr-windows-aarch64.exe \
     --out packaging/winget/manifests/e/E4crypt3d/Netr/0.1.0
   ```

   The script computes each `InstallerSha256` from the file it is given, so the
   hash always matches the asset that was uploaded.

3. Validate with the winget client on Windows:

   ```powershell
   winget validate .\packaging\winget\manifests\e\E4crypt3d\Netr\0.1.0
   ```

4. Fork `microsoft/winget-pkgs`, copy the version folder into
   `manifests/e/E4crypt3d/Netr/`, and open a pull request.

The `InstallerUrl` points at the GitHub release asset, which is the publisher's
own release location - the policy requires that.
