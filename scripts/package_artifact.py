#!/usr/bin/env python3
"""Stage the CLI, Tk script, docs, and generated notices into a zip artifact."""

import argparse
import hashlib
import platform
from pathlib import Path
import shutil
import zipfile


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary-dir", type=Path, required=True)
    parser.add_argument("--notices-dir", type=Path, required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    args = parser.parse_args()

    executable = args.binary_dir / ("d2f.exe" if platform.system() == "Windows" else "d2f")
    if not executable.is_file():
        raise SystemExit(f"built CLI not found: {executable}")
    if not (args.notices_dir / "THIRD-PARTY-NOTICES.txt").is_file():
        raise SystemExit("generated third-party notices are missing")
    args.output_dir.mkdir(parents=True, exist_ok=True)
    system = {"Windows": "windows", "Darwin": "macos", "Linux": "linux"}.get(platform.system(), platform.system().lower())
    machine = {"AMD64": "x86_64", "arm64": "aarch64"}.get(platform.machine(), platform.machine().lower())
    name = f"d2f-v2-{system}-{machine}"
    package = args.output_dir / name
    if package.exists():
        raise SystemExit(f"refusing to reuse existing staging directory: {package}")
    package.mkdir()
    shutil.copy2(executable, package / executable.name)
    if platform.system() != "Windows":
        (package / executable.name).chmod(0o755)
    shutil.copy2(Path(__file__).resolve().parents[1] / "gui" / "d2f_gui.py", package / "d2f_gui.py")
    repository = Path(__file__).resolve().parents[1]
    for document in ("README.md", "FORMAT.md"):
        shutil.copy2(repository / document, package / document)
    shutil.copytree(args.notices_dir, package / "THIRD-PARTY-NOTICES")
    (package / "PACKAGE-INFO.txt").write_text(
        "Data2Filename v2 CLI and Tk script bundle.\n"
        "The CLI was built with the optional compression and Reed-Solomon features.\n"
        "Run d2f_gui.py with Python 3 and Tk; it uses the adjacent d2f executable.\n"
        "The bundle contains generated Cargo and Rust notices in THIRD-PARTY-NOTICES.\n",
        encoding="utf-8",
    )
    files = sorted(path for path in package.rglob("*") if path.is_file())
    (package / "SHA256SUMS").write_bytes(
        "".join(f"{sha256(path)}  {path.relative_to(package).as_posix()}\n" for path in files).encode("ascii")
    )
    archive = args.output_dir / f"{name}.zip"
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as bundle:
        for path in sorted(package.rglob("*")):
            if path.is_file():
                bundle.write(path, path.relative_to(args.output_dir))
    checksum = sha256(archive)
    archive.with_suffix(archive.suffix + ".sha256").write_bytes(
        f"{checksum}  {archive.name}\n".encode("ascii")
    )
    print(archive)
    print(f"SHA-256 {checksum}")


if __name__ == "__main__":
    main()
