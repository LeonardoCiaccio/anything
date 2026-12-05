#!/usr/bin/env python3
"""Writes the description of a release that winget wants: its "manifest".

    packaging/winget/manifest.py <version> <setup program> <its address> <folder>

<setup program> is anything-<version>-windows-x64-setup.exe as it was
published, <its address> where it can be downloaded from, and <folder> where
to put the three files of the manifest. In Microsoft's catalogue,
github.com/microsoft/winget-pkgs, they belong in
manifests/p/prash-p/Anything/<version>/.

What is said here about the setup program is what packaging/windows/
installer.nsi does: made with NSIS (which winget runs with /S), for the
current user only, listed among the installed programs as "Anything" by
"Anything contributors" under the key "Anything".
"""
import datetime
import hashlib
import pathlib
import sys

IDENTIFIER = "prash-p.Anything"
# The oldest form that says all of this; every winget in use reads it.
FORM = "1.6.0"
REPOSITORY = "https://github.com/prash-p/anything"


def head(kind):
    return (
        f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.{kind}.{FORM}.schema.json\n"
        "\n"
        f"PackageIdentifier: {IDENTIFIER}\n"
    )


def tail(kind):
    return f"ManifestType: {kind}\nManifestVersion: {FORM}\n"


def main():
    if len(sys.argv) != 5:
        sys.exit(__doc__)
    version, setup, address, folder = sys.argv[1:]
    digest = hashlib.sha256(pathlib.Path(setup).read_bytes()).hexdigest().upper()
    today = datetime.datetime.now(datetime.timezone.utc).date().isoformat()
    files = {
        f"{IDENTIFIER}.yaml": head("version")
        + f"PackageVersion: {version}\nDefaultLocale: en-US\n"
        + tail("version"),
        f"{IDENTIFIER}.installer.yaml": head("installer")
        + f"""PackageVersion: {version}
InstallerType: nullsoft
Scope: user
InstallModes:
- interactive
- silent
UpgradeBehavior: install
ProductCode: Anything
ReleaseDate: {today}
AppsAndFeaturesEntries:
- DisplayName: Anything
  Publisher: Anything contributors
  ProductCode: Anything
Installers:
- Architecture: x64
  InstallerUrl: {address}
  InstallerSha256: {digest}
"""
        + tail("installer"),
        f"{IDENTIFIER}.locale.en-US.yaml": head("defaultLocale")
        + f"""PackageVersion: {version}
PackageLocale: en-US
Publisher: Anything contributors
PublisherUrl: {REPOSITORY}
PublisherSupportUrl: {REPOSITORY}/issues
PackageName: Anything
PackageUrl: {REPOSITORY}
License: MIT
LicenseUrl: {REPOSITORY}/blob/v{version}/LICENSE
ShortDescription: Finds any file the moment you start typing, by its name or by the text inside it.
Description: |-
  Anything is a desktop search tool. It lists files as fast as you can type,
  and it also looks inside them: PDF, Word, Excel, PowerPoint, OpenDocument,
  RTF, e-books, web pages, plain text and source code, and scanned documents
  and pictures, which it reads with text recognition. Each result shows where
  the words were found, and the preview marks every match on the page.
Moniker: anything
Tags:
- search
- file-search
- full-text-search
- desktop-search
- ocr
- pdf
ReleaseNotesUrl: {REPOSITORY}/releases/tag/v{version}
"""
        + tail("defaultLocale"),
    }
    out = pathlib.Path(folder)
    out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        # (Without newline translation: the same bytes on Windows.)
        (out / name).write_text(text, encoding="utf-8", newline="\n")
        print(out / name)


if __name__ == "__main__":
    main()
