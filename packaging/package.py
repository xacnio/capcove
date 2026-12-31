"""Builds the installers from the release binary; arguments go to the bundler.

The bundler (Tauri CLI) only reads its settings next to Cargo.toml, so they are copied there while it runs.
The sidecars and resource packs are also put next to the release binary, so it runs on its own too.
"""
import platform
import shutil
import subprocess
import sys
from pathlib import Path

root = Path(__file__).resolve().parent.parent
config = root / "tauri.conf.json"
npx = shutil.which("npx") or sys.exit("Node.js (npx) is required")

args = sys.argv[1:]
target = args[args.index("--target") + 1] if "--target" in args else None
host = {"AMD64": "x86_64-pc-windows-msvc", "ARM64": "aarch64-pc-windows-msvc"}.get(platform.machine())
release = root / "target" / target / "release" if target else root / "target" / "release"
triple = target or host

for tool in ("ffmpeg", "ffprobe"):
    source = root / "packaging" / "binaries" / f"{tool}-{triple}.exe"
    if source.is_file():
        shutil.copyfile(source, release / f"{tool}.exe")
(release / "resources").mkdir(parents=True, exist_ok=True)
for pack in (root / "resources").glob("*.pack"):
    shutil.copyfile(pack, release / "resources" / pack.name)
# The licenses the program is distributed under, as in the installed folder.
(release / "licenses").mkdir(exist_ok=True)
for notice in (root / "packaging" / "legal" / "LICENSE.txt", root / "packaging" / "legal" / "GPL-3.0.txt", root / "THIRD-PARTY-NOTICES.md"):
    shutil.copyfile(notice, release / "licenses" / notice.name)

shutil.copyfile(root / "packaging" / "bundle.json", config)
try:
    status = subprocess.run([npx, "--yes", "@tauri-apps/cli@2.11.2", "bundle", *args], cwd=root).returncode
finally:
    config.unlink()
sys.exit(status)
