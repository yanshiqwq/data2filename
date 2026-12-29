#!/usr/bin/env python3
"""Collect audited notices from the exact Cargo graph. Run after cargo fetch --locked."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess

def run(*args):
    return subprocess.check_output(args).decode("utf-8")

def documents(crate):
    name, license = crate["name"], crate["license"]
    root = Path(crate["manifest_path"]).parent
    def read(filename):
        return (root / filename).read_text(encoding="utf-8")
    if not (crate["source"] or "").startswith("registry+"):
        raise ValueError(f"review non-registry source for {name}")
    files = []
    if license in ("MIT OR Apache-2.0", "Apache-2.0 OR MIT", "MIT/Apache-2.0",
                   "Apache-2.0/MIT", "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
                   "(MIT OR Apache-2.0) AND Unicode-3.0"):
        files.append("license-mit" if name.startswith("windows-") else "LICENSE-MIT")
        if "Unicode-3.0" in license:
            files.append("LICENSE-UNICODE")
    elif license in ("MIT", "BSD-3-Clause"):
        files.append("LICENSE.txt" if name == "libm" else "LICENSE")
    elif name in ("blake3", "constant_time_eq") and license.startswith("CC0-1.0 OR "):
        files.append("LICENSE_CC0" if name == "blake3" else "LICENSE-CC0")
    elif (name, crate["version"], license) == (
        "zstd-sys", "2.2.1+zstd.1.6.0", "BSD-3-Clause AND BSD-2-Clause"
    ):
        files.extend(("LICENSE", "LICENSE.BSD-2-Clause", "LICENSE.BSD-3-Clause", "zstd/LICENSE"))
    else:
        raise ValueError(f"review {name} {crate['version']}: {license}")
    for path in sorted(root.iterdir()):
        if path.is_file() and path.name.upper().split(".")[0] in ("COPYRIGHT", "NOTICE"):
            files.append(path.name)
    for filename in files:
        text = read(filename)
        if not text.strip():
            raise ValueError(f"empty notice: {name}/{filename}")
        yield filename, text
    if name == "zstd-sys":
        # Only the copyright/licensing comments, never implementation code.
        for src in ("common/xxhash.h", "common/threading.h", "dictBuilder/divsufsort.c"):
            filename = f"zstd/lib/{src}"
            header, end, _ = read(filename).partition("*/")
            if not end or not header.startswith("/*") or "Copyright" not in header or len(header) > 2000:
                raise ValueError(f"review header in {filename}")
            yield filename + " (license header)", header + end + "\n"

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("directory", type=Path, help="artifact staging directory")
    p.add_argument("--target", default=run("rustc", "-vV").split("host: ")[1].splitlines()[0])
    p.add_argument("--all-features", action="store_true")
    p.add_argument("--no-default-features", action="store_true")
    p.add_argument("--features")
    args = p.parse_args()
    opts = []
    if args.all_features:
        opts += ["--all-features"]
    if args.no_default_features:
        opts += ["--no-default-features"]
    if args.features:
        opts += ["--features", args.features]
    data = json.loads(run("cargo", "metadata", "--locked", "--offline", "--format-version", "1", *opts))
    root = data["resolve"]["root"]
    if not root:
        raise ValueError("run from the d2f package")
    # Metadata filtered solely by target can omit host-side build dependencies.
    tree = run("cargo", "tree", "--locked", "--offline", "--color", "never",
               "--target", args.target, "--edges", "normal,build",
               "--prefix", "none", "--format", "{p}", *opts)
    keys = set()
    for line in tree.splitlines():
        name, version, *_ = line.split()
        if not version.startswith("v"):
            raise ValueError(f"unexpected cargo tree row: {line}")
        keys.add((name, version[1:]))
    crates = [c for c in data["packages"] if (c["name"], c["version"]) in keys]
    if len(crates) != len(keys) or len({(c["name"], c["version"]) for c in crates}) != len(keys):
        raise ValueError("unmatched or ambiguous packages in the resolved graph")
    crates = [c for c in crates if c["id"] != root]
    features = next(n["features"] for n in data["resolve"]["nodes"] if n["id"] == root)
    lock_hash = hashlib.sha256((Path(data["workspace_root"]) / "Cargo.lock").read_bytes()).hexdigest()
    lines = ["Data2Filename third-party notices", "Includes build dependencies and procedural macros.",
             "Cargo.lock SHA-256 " + lock_hash, "Target " + args.target,
             "Features " + ", ".join(sorted(features)), ""]
    for c in sorted(crates, key=lambda c: (c["name"], c["version"])):
        lines.extend(["=" * 72, f"{c['name']} {c['version']}  |  {c['license']}",
                      f"https://crates.io/crates/{c['name']}/{c['version']}"])
        for label, content in documents(c):
            lines.extend(["", f"--- {label} ---", content])
    out = args.directory
    out.mkdir(exist_ok=True, parents=True)
    rust = Path(run("rustc", "--print", "sysroot").strip()) / "share/doc/rust"
    std = rust / "COPYRIGHT-library.html"
    if std.is_file():
        shutil.copyfile(std, out / "RUST-STDLIB.html")
    else:
        # Earlier toolchains ship a project-wide COPYRIGHT instead.
        for f in ("COPYRIGHT", "LICENSE-MIT", "LICENSE-APACHE"):
            shutil.copyfile(rust / f, out / ("RUST-" + f + ".txt"))
    (out / "THIRD-PARTY-NOTICES.txt").write_bytes(("\n".join(lines)+"\n").encode("utf-8"))
    print(f"{args.target}: {len(crates)} Cargo dependencies + Rust notices")

if __name__ == "__main__":
    main()
