#!/usr/bin/env python3
"""Generate the winget manifests for a Netr release.

Computes each InstallerSha256 from the built binary, so the manifest always
matches the asset that was uploaded to the release.
"""

import argparse
import hashlib
import pathlib
import sys

PACKAGE_ID = "E4crypt3d.Netr"
PUBLISHER = "E4crypt3d"
PACKAGE_NAME = "Netr"
MANIFEST_VERSION = "1.28.0"
REPO = "https://github.com/E4crypt3d/netr"


def sha256(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest().upper()


def installer_yaml(version: str, installers: list[tuple[str, pathlib.Path]]) -> str:
    lines = [
        "# yaml-language-server: $schema=https://aka.ms/winget-manifest.installer.1.28.0.schema.json",
        "",
        f"PackageIdentifier: {PACKAGE_ID}",
        f"PackageVersion: {version}",
        "InstallerType: portable",
        "Commands:",
        "- netr",
        "Installers:",
    ]
    for arch, path in installers:
        lines += [
            f"- Architecture: {arch}",
            f"  InstallerUrl: {REPO}/releases/download/windows-v{version}/{path.name}",
            f"  InstallerSha256: {sha256(path)}",
        ]
    lines += [
        "ManifestType: installer",
        f"ManifestVersion: {MANIFEST_VERSION}",
        "",
    ]
    return "\n".join(lines)


def version_yaml(version: str) -> str:
    return "\n".join([
        "# yaml-language-server: $schema=https://aka.ms/winget-manifest.version.1.28.0.schema.json",
        "",
        f"PackageIdentifier: {PACKAGE_ID}",
        f"PackageVersion: {version}",
        "DefaultLocale: en-US",
        "ManifestType: version",
        f"ManifestVersion: {MANIFEST_VERSION}",
        "",
    ])


def locale_yaml() -> str:
    return "\n".join([
        "# yaml-language-server: $schema=https://aka.ms/winget-manifest.defaultLocale.1.28.0.schema.json",
        "",
        f"PackageIdentifier: {PACKAGE_ID}",
        "PackageLocale: en-US",
        f"Publisher: {PUBLISHER}",
        f"PublisherUrl: {REPO}",
        f"PublisherSupportUrl: {REPO}/issues",
        f"PackageName: {PACKAGE_NAME}",
        f"PackageUrl: {REPO}",
        "License: MIT",
        f"LicenseUrl: {REPO}/blob/main/LICENSE",
        "ShortDescription: Native notification-area network speed monitor",
        "Description: |-",
        "  Netr shows per-interface network speed in the Windows notification area,",
        "  with a popup listing live rates, a traffic graph and each interface's link",
        "  type. It is a single native Rust binary: no Electron, no WebView, no installer.",
        "Moniker: netr",
        "Tags:",
        "- network",
        "- monitor",
        "- speed",
        "- tray",
        "ManifestType: defaultLocale",
        f"ManifestVersion: {MANIFEST_VERSION}",
        "",
    ])


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--version", required=True)
    ap.add_argument("--x64", required=True, type=pathlib.Path)
    ap.add_argument("--arm64", type=pathlib.Path)
    ap.add_argument("--out", required=True, type=pathlib.Path)
    args = ap.parse_args()

    installers = [("x64", args.x64)]
    if args.arm64:
        installers.append(("arm64", args.arm64))
    for _, path in installers:
        if not path.is_file():
            print(f"missing installer: {path}", file=sys.stderr)
            return 1

    out: pathlib.Path = args.out
    out.mkdir(parents=True, exist_ok=True)
    (out / f"{PACKAGE_ID}.yaml").write_text(version_yaml(args.version))
    (out / f"{PACKAGE_ID}.installer.yaml").write_text(
        installer_yaml(args.version, installers)
    )
    (out / f"{PACKAGE_ID}.locale.en-US.yaml").write_text(locale_yaml())
    print(f"wrote {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
