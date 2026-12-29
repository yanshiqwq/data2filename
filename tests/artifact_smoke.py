#!/usr/bin/env python3
"""Unpack a platform zip, verify its checksums, and run a real CLI round trip."""

import argparse
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="the zip path or a directory containing one zip")
    args = parser.parse_args()
    if args.archive.is_dir():
        archives = sorted(args.archive.glob("*.zip"))
        if len(archives) != 1:
            raise SystemExit(f"expected one zip in {args.archive}, found {len(archives)}")
        archive = archives[0].resolve()
    else:
        archive = args.archive.resolve()
    checksum_file = archive.with_suffix(archive.suffix + ".sha256")
    expected_archive_hash = checksum_file.read_text(encoding="ascii").split()[0]
    if digest(archive) != expected_archive_hash:
        raise AssertionError("archive checksum does not match its sidecar")

    with tempfile.TemporaryDirectory(prefix="d2f-artifact-smoke-") as directory:
        root = Path(directory)
        with zipfile.ZipFile(archive) as bundle:
            entries = bundle.namelist()
            if any(Path(entry).is_absolute() or ".." in Path(entry).parts for entry in entries):
                raise AssertionError("archive contains an unsafe path")
            bundle.extractall(root)
            for entry in bundle.infolist():
                mode = entry.external_attr >> 16
                extracted = root / entry.filename
                if entry.create_system == 3 and mode & 0o111 and extracted.is_file():
                    extracted.chmod(mode & 0o777)
        packages = [path for path in root.iterdir() if path.is_dir()]
        if len(packages) != 1:
            raise AssertionError(f"expected one package directory, found {packages}")
        package = packages[0]
        sums = package / "SHA256SUMS"
        for line in sums.read_text(encoding="utf-8").splitlines():
            expected, relative = line.split("  ", 1)
            if digest(package / relative) != expected:
                raise AssertionError(f"package file checksum failed: {relative}")
        cli = package / ("d2f.exe" if sys.platform == "win32" else "d2f")
        gui = package / "d2f_gui.py"
        notices = package / "THIRD-PARTY-NOTICES" / "THIRD-PARTY-NOTICES.txt"
        rust_notices = list((package / "THIRD-PARTY-NOTICES").glob("RUST-*"))
        if not cli.is_file() or not gui.is_file() or not notices.is_file() or not rust_notices:
            raise AssertionError("package is missing the CLI, GUI script, or third-party notices")
        subprocess.run([str(cli), "--version"], check=True, capture_output=True, text=True)

        source = root / "sample.bin"
        expected_bytes = b"artifact-smoke-" * 1024
        source.write_bytes(expected_bytes)
        box = root / "box"
        subprocess.run(
            [str(cli), "encode", "--compress", "--redundancy", "4:2", "--", str(source), str(box)],
            check=True,
            capture_output=True,
            text=True,
        )
        names = sorted(path.name for path in box.iterdir())
        if not names or any((box / name).stat().st_size != 0 for name in names):
            raise AssertionError("packaged CLI encode did not produce only zero-byte files")
        inspection = subprocess.run([str(cli), "inspect", str(box)], check=True, capture_output=True, text=True)
        if "Status: complete" not in inspection.stdout:
            raise AssertionError("packaged CLI inspect did not report a complete set")

        rehomed = root / "names-only"
        rehomed.mkdir()
        for name in reversed(names):
            (rehomed / name).touch()
        data_name = next(name for name in names if "-D-" in name)
        parity_name = next(name for name in names if "-P-00000000-" in name)
        (rehomed / data_name).unlink()
        (rehomed / parity_name).unlink()
        restored = root / "restored.bin"
        subprocess.run([str(cli), "decode", str(rehomed), str(restored)], check=True, capture_output=True, text=True)
        if restored.read_bytes() != expected_bytes:
            raise AssertionError("packaged CLI failed the name-only recovery round trip")
        print(f"unpack smoke passed for {archive.name}: {len(names)} zero-byte names and decoded recovery")


if __name__ == "__main__":
    main()
