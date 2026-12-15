# Homebrew cask

Netr for macOS is a plain binary, so the cask is a `binary` artifact (no app
bundle, no installer). Homebrew's cask rules for binaries:

- `url` points at the release asset and must be HTTPS.
- `sha256` is the hash of the file the `url` serves.
- `version` is the release version, used to interpolate the URL.
- `depends_on macos` states the minimum supported macOS.

## Layout

```
Casks/netr.rb
```

## Submitting

1. Build the universal binary (the macOS workflow does this) and note its
   SHA256:

   ```bash
   shasum -a 256 dist/netr-macos-universal
   ```

2. Fill `packaging/homebrew/netr.rb` with the version and hash.

3. Test locally:

   ```bash
   brew install --cask ./packaging/homebrew/netr.rb
   ```

4. To publish, open a pull request against `Homebrew/homebrew-cask` adding
   `Casks/netr.rb` (a new cask needs one PR per cask).
