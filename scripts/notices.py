"""Collect the actual Windows build's bundled license texts from Cargo's cache."""
from collections import defaultdict
from pathlib import Path
import json
import subprocess

root = Path(__file__).resolve().parent.parent
out = root / "licenses"
target = "x86_64-pc-windows-msvc"


def cargo(*args):
    return subprocess.check_output(
        ["cargo", *args, "--locked", "--target" if args[0] == "tree" else "--filter-platform", target],
        cwd=root,
    ).decode("utf8")


tree = {line.split(" (")[0] for line in cargo(
    "tree", "--prefix", "none", "--edges", "normal,build", "--format", "{p}"
).splitlines()}
packages = json.loads(cargo("metadata", "--format-version", "1"))["packages"]
texts = defaultdict(list)
index = []
for pkg in packages:
    name = pkg["name"]
    label = f"{name} v{pkg['version']}"
    if not pkg["source"] or label not in tree:
        continue
    license_id = pkg["license"]
    index.append(f"{label}  |  {license_id}  |  https://crates.io/crates/{name}/{pkg['version']}")
    folder = Path(pkg["manifest_path"]).parent
    files = [f for f in folder.iterdir() if f.is_file() and f.name.lower().startswith(
        ("license", "licence", "notice", "copyright", "copying", "unlicense"))]
    files += [f for f in (folder / "LICENSES").glob("*") if f.is_file()
              and not f.name.startswith(("GPL-", "LicenseRef-Slint-Software"))]
    if name == "taffy":
        files = [out / "taffy-MIT.txt"]
    elif name == "clipboard-win":
        files = [out / "BSL-1.0.txt"]
    elif name.startswith("lyon_") and not files:
        files = [out / "Apache-2.0.txt"]
    if not files:
        raise ValueError(f"Review missing notices for {label}")
    for f in sorted(files):
        body = f.read_text(encoding="utf-8-sig").strip()
        texts[body].append(f"{label} / {f.name}")

if len(index) != len(tree) - 1:
    raise ValueError(f"Check dependency coverage: {sorted(tree - {l.split('  |')[0] for l in index})}")
sections = [
    "EverWM | Third-party software notices",
    "Windows x64, including build dependencies. The index lists upstream license expressions.\n"
    "Slint is used under its Royalty-free 2.0 license. The application includes AboutSlint.\n"
    "The Unbounded typeface and NSIS installer notices are in OFL.txt and NSIS.txt.\n"
    "Upstream texts are grouped by identical content. Alternative licenses are included for reference.",
    "\n".join(index),
]
for text, crates in texts.items():
    sections.append("=" * 72 + "\n" + "\n".join(crates) + "\n\n" + text)
(out / "THIRD-PARTY.txt").write_text("\n\n".join(sections) + "\n", encoding="utf8", newline="\n")
print(len(index), "packages,", len(texts), "distinct notices")
