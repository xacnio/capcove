"""Writes the updater manifest installed copies read: latest-json.py <assets dir> <version> <repo> <notes file>"""
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

assets, version, repo = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
notes = Path(sys.argv[4]).read_text(encoding="utf-8").strip()
base = f"https://github.com/{repo}/releases/download/v{version}"

# File name to the platform keys it serves; the plain "os-arch" key is what older copies fall back to.
files = {}
for arch, key in (("x64", "x86_64"), ("arm64", "aarch64")):
    files[f"Capcove_{version}_{arch}-setup.exe"] = [f"windows-{key}", f"windows-{key}-nsis"]
    files[f"Capcove_{version}_{arch}_en-US.msi"] = [f"windows-{key}-msi"]

platforms = {}
for name, keys in files.items():
    signature = assets / f"{name}.sig"
    if not (assets / name).is_file() or not signature.is_file():
        sys.exit(f"missing {name} or its signature")
    entry = {"signature": signature.read_text().strip(), "url": f"{base}/{name}"}
    platforms.update({key: entry for key in keys})

manifest = {
    "version": version,
    "notes": notes,
    "pub_date": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "platforms": platforms,
}
(assets / "latest.json").write_text(json.dumps(manifest, indent=2) + "\n")
