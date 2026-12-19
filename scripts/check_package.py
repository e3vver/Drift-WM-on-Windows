"""Validate the two local release assets and the full portable payload."""
from hashlib import sha256
from pathlib import Path
from zipfile import ZipFile

root = Path(__file__).resolve().parent.parent
stage = root / "target" / "package"
dist = root / "dist"
version = "0.2.4"
exe = stage / "EverWM.exe"
raw = exe.read_bytes()
assert raw[:2] == b"MZ" and raw == (root / "target/release/EverWM.exe").read_bytes()
for path in (Path.home(), root):
    for fmt in ("utf8", "utf-16le"):
        for spelling in (str(path), path.as_posix()):
            if spelling.lower().encode(fmt) in raw.lower():
                raise ValueError("Local path in binary. Check compiler path remapping.")

sums = (dist / "SHA256SUMS.txt").read_text(encoding="ascii").splitlines()
assert len(sums) == 2
for name in ("Portable-x64.zip", "Setup-x64.exe"):
    file = dist / f"EverWM-{version}-{name}"
    assert f"{sha256(file.read_bytes()).hexdigest()}  {file.name}" in sums
expected = {item.relative_to(stage).as_posix() for item in stage.rglob("*") if item.is_file()}
assert {"LICENSE", "README.md", "EverWM.exe", "licenses/THIRD-PARTY.txt"} <= expected
with ZipFile(dist / f"EverWM-{version}-Portable-x64.zip") as archive:
    assert len(archive.namelist()) == len(expected)
    for name in archive.namelist():
        relative = name.replace("\\", "/")
        assert relative in expected
        expected.remove(relative)
        assert archive.read(name) == (stage / relative).read_bytes()
    assert not expected
print("Release checks passed. EverWM.exe SHA-256", sha256(raw).hexdigest())
