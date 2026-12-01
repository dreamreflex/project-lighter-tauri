#!/usr/bin/env python3
"""Package a previously built native binary; uses only Python's standard library."""
import argparse
import hashlib
import os
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parent.parent
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]


def copy(source, target, executable=False):
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, target)
    target.chmod(0o755 if executable else 0o644)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--output", type=Path, default=ROOT / "packages")
    parser.add_argument("--platform", choices=["linux", "windows", "macos"], default={"Linux": "linux", "Windows": "windows", "Darwin": "macos"}.get(platform.system()))
    parser.add_argument("--arch", choices=["x64", "arm64"], default="arm64" if platform.machine().lower() in {"aarch64", "arm64"} else "x64")
    parser.add_argument("--installer", action="store_true", help="Also build DEB on Linux / NSIS on Windows")
    args = parser.parse_args()
    binary = (args.binary or ROOT / "target/release" / ("project-launcher.exe" if args.platform == "windows" else "project-launcher")).resolve()
    if not binary.is_file() or binary.stat().st_size == 0:
        parser.error(f"Missing release binary: {binary}; run cargo build --release --locked first")
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    label = f"{args.platform}-{args.arch}"
    stem = f"project-launcher-{VERSION}-{label}"
    generated = []
    with tempfile.TemporaryDirectory(prefix="project-launcher-package-") as temp:
        stage = Path(temp)
        portable = stage / stem
        copy(ROOT / "README.md", portable / "README.md")
        shutil.copytree(ROOT / "assets/legal", portable / "legal")
        for file in (portable / "legal").iterdir():
            file.chmod(0o644)
        if args.platform == "macos":
            contents = portable / "ProjectLauncher.app/Contents"
            copy(binary, contents / "MacOS/project-launcher", True)
            copy(ROOT / "assets/icon.icns", contents / "Resources/icon.icns")
            with (contents / "Info.plist").open("wb") as file:
                plistlib.dump({"CFBundleExecutable": "project-launcher", "CFBundleName": "ProjectLauncher", "CFBundleDisplayName": "项目启动器", "CFBundleIdentifier": "com.projectlauncher.app", "CFBundlePackageType": "APPL", "CFBundleShortVersionString": VERSION, "CFBundleVersion": VERSION, "CFBundleIconFile": "icon.icns", "LSMinimumSystemVersion": "13.0", "NSHighResolutionCapable": True}, file)
        else:
            copy(binary, portable / ("project-launcher.exe" if args.platform == "windows" else "project-launcher"), True)
            if args.platform == "linux":
                copy(ROOT / "packaging/com.projectlauncher.app.desktop", portable / "com.projectlauncher.app.desktop")
                copy(ROOT / "assets/icon.png", portable / "com.projectlauncher.app.png")
        if args.platform == "windows":
            archive = output / f"{stem}.zip"
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as file:
                for path in portable.rglob("*"):
                    if path.is_file():
                        file.write(path, path.relative_to(stage))
        else:
            archive = output / f"{stem}.tar.gz"
            with tarfile.open(archive, "w:gz") as file:
                file.add(portable, arcname=stem)
        generated.append(archive)
        if args.installer and args.platform == "linux":
            deb = stage / "deb"
            copy(binary, deb / "usr/bin/project-launcher", True)
            copy(ROOT / "packaging/com.projectlauncher.app.desktop", deb / "usr/share/applications/com.projectlauncher.app.desktop")
            copy(ROOT / "assets/icon.png", deb / "usr/share/icons/hicolor/128x128/apps/com.projectlauncher.app.png")
            shutil.copytree(ROOT / "assets/legal", deb / "usr/share/doc/project-launcher/legal")
            (deb / "DEBIAN").mkdir()
            arch = "amd64" if args.arch == "x64" else "arm64"
            # Derive shared library requirements from the final ELF rather than guessing glibc versions.
            probe = stage / "probe"
            (probe / "debian").mkdir(parents=True)
            (probe / "debian/control").write_text("Source: project-launcher\nSection: devel\nPriority: optional\nMaintainer: ProjectLauncher contributors\nStandards-Version: 4.6.2\n\nPackage: project-launcher\nArchitecture: any\nDescription: ProjectLauncher native project launcher\n")
            result = subprocess.run(["dpkg-shlibdeps", "-O", f"-e{binary}"], cwd=probe, check=True, text=True, capture_output=True)
            dependency = next(line.split("=", 1)[1] for line in result.stdout.splitlines() if line.startswith("shlibs:Depends="))
            dependency += ", libfontconfig1, libxkbcommon0, libx11-6, libxcursor1, libxi6, libxrandr2, libwayland-client0, libwayland-cursor0"
            (deb / "DEBIAN/control").write_text(f"Package: project-launcher\nVersion: {VERSION}\nArchitecture: {arch}\nMaintainer: ProjectLauncher contributors\nSection: devel\nPriority: optional\nDepends: {dependency}\nRecommends: zenity | kdialog, fonts-noto-cjk\nDescription: ProjectLauncher native project launcher\n")
            for path in [deb, *deb.rglob("*")]:
                path.chmod(0o755 if path.is_dir() or path == deb / "usr/bin/project-launcher" else 0o644)
            installer = output / f"{stem}.deb"
            subprocess.run(["dpkg-deb", "--root-owner-group", "--build", str(deb), str(installer)], check=True)
            generated.append(installer)
        elif args.installer and args.platform == "windows":
            installer = output / f"{stem}-setup.exe"
            makensis = shutil.which("makensis") or str(Path(os.environ.get("ProgramFiles(x86)", "C:/Program Files (x86)")) / "NSIS/makensis.exe")
            prefix = "/" if os.name == "nt" else "-"
            subprocess.run([makensis, f"{prefix}DVERSION={VERSION}", f"{prefix}DSOURCE={portable}", f"{prefix}DOUTPUT={installer}", str(ROOT / "packaging/project-launcher.nsi")], check=True)
            generated.append(installer)
    checksum = output / f"{stem}.sha256"
    checksum.write_text("".join(f"{hashlib.sha256(file.read_bytes()).hexdigest()}  {file.name}\n" for file in generated))
    for file in [*generated, checksum]:
        print(file)


if __name__ == "__main__":
    main()
