"""Verify this run's complete artifact set, upload a draft, then publish."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib

version = tomllib.loads(Path("Cargo.toml").read_text())["package"]["version"]
tag = os.environ["RELEASE_TAG"]
if not re.fullmatch(r"v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?", tag) or tag != f"v{version}":
    raise SystemExit("Tag must match Cargo.toml version")
expected = {
    f"project-launcher-{version}-linux-x64.tar.gz", f"project-launcher-{version}-linux-x64.deb",
    f"project-launcher-{version}-windows-x64.zip", f"project-launcher-{version}-windows-x64-setup.exe",
    f"project-launcher-{version}-macos-arm64.tar.gz",
    *[f"project-launcher-{version}-{label}.{suffix}" for label in ["linux-x64", "windows-x64", "macos-arm64"] for suffix in ["sha256", "sigstore.json"]],
}
folder = Path("packages")
files = sorted(folder.iterdir())
if {p.name for p in files} != expected or any(not p.is_file() or p.stat().st_size == 0 for p in files):
    raise SystemExit("Incomplete or unexpected release artifact set")
for manifest in folder.glob("*.sha256"):
    for line in manifest.read_text().splitlines():
        digest, name = line.split("  ", 1)
        if name not in expected or hashlib.sha256((folder / name).read_bytes()).hexdigest() != digest:
            raise SystemExit(f"Checksum mismatch: {name}")
checksum = folder / "SHA256SUMS"
checksum.write_text("".join(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in files))
files.append(checksum)
# Only create a new draft; gh refuses to create a duplicate release.
command = ["gh", "release", "create", tag, "--verify-tag", "--draft", "--title", f"ProjectLauncher {tag} · 项目启动器"]
notes = Path("docs/releases") / f"{tag}.md"
if notes.is_file():
    command.extend(["--notes-file", str(notes)])
else:
    command.append("--generate-notes")
if "-" in version:
    command.append("--prerelease")
subprocess.run([*command, *map(str, files)], check=True)
release = json.loads(subprocess.check_output(["gh", "release", "view", tag, "--json", "isDraft,assets"], text=True))
if not release["isDraft"] or {a["name"]: a["size"] for a in release["assets"]} != {p.name: p.stat().st_size for p in files}:
    raise SystemExit("Draft asset verification failed; draft retained for inspection")
subprocess.run(["gh", "release", "edit", tag, "--draft=false", "--latest=false" if "-" in version else "--latest"], check=True)
