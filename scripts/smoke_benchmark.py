#!/usr/bin/env python3
"""Create a deterministic binary sample and measure a real d2f round trip."""

import argparse
import pathlib
import subprocess
import tempfile
import time


def sample_bytes(size):
    state = 0x8F319A27D45B61C3
    result = bytearray(size)
    for index in range(size):
        state ^= (state << 13) & 0xFFFFFFFFFFFFFFFF
        state ^= state >> 7
        state ^= (state << 17) & 0xFFFFFFFFFFFFFFFF
        result[index] = (state >> 24) & 0xFF
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("d2f", type=pathlib.Path, help="path to the built d2f executable")
    parser.add_argument("--size-mib", type=int, default=1)
    parser.add_argument("--compress", action="store_true", help="request adaptive zstd compression")
    parser.add_argument("--redundancy", help="optional K:M Reed-Solomon parity, e.g. 8:2")
    parser.add_argument("--pattern", choices=["random", "repeated"], default="random")
    args = parser.parse_args()
    executable = args.d2f.resolve()
    if not executable.is_file():
        parser.error(f"executable does not exist: {executable}")
    if args.size_mib < 1:
        parser.error("--size-mib must be at least 1")

    size = args.size_mib * 1024 * 1024
    with tempfile.TemporaryDirectory(prefix="d2f-bench-") as temporary:
        root = pathlib.Path(temporary)
        source = root / f"sample_{args.size_mib}MiB.binary"
        box = root / "box"
        restored = root / "restored.binary"
        source.write_bytes(sample_bytes(size) if args.pattern == "random" else b"A" * size)
        encode_args = [executable, "encode", source, box]
        if args.compress:
            encode_args.append("--compress")
        if args.redundancy:
            encode_args.extend(["--redundancy", args.redundancy])

        started = time.perf_counter()
        subprocess.run(encode_args, check=True)
        encode_seconds = time.perf_counter() - started
        encoded_files = list(box.iterdir())
        if not encoded_files or any(entry.stat().st_size != 0 for entry in encoded_files):
            raise RuntimeError("encode did not produce only zero-byte files")

        started = time.perf_counter()
        subprocess.run([executable, "decode", box, restored], check=True)
        decode_seconds = time.perf_counter() - started
        if restored.read_bytes() != source.read_bytes():
            raise RuntimeError("decoded bytes differ from the source")

        print(f"sample_bytes={size}")
        print(f"zero_byte_files={len(encoded_files)}")
        print(f"compression_requested={args.compress}")
        print(f"redundancy={args.redundancy or 'off'}")
        print(f"pattern={args.pattern}")
        print(f"encode_wall_seconds={encode_seconds:.3f}")
        print(f"decode_wall_seconds={decode_seconds:.3f}")
        print(f"end_to_end_wall_seconds={encode_seconds + decode_seconds:.3f}")
        print(f"encode_wall_mib_per_second={size / (1024 * 1024) / encode_seconds:.2f}")
        print(f"decode_wall_mib_per_second={size / (1024 * 1024) / decode_seconds:.2f}")
        print(
            "end_to_end_wall_mib_per_second="
            f"{size / (1024 * 1024) / (encode_seconds + decode_seconds):.2f}"
        )


if __name__ == "__main__":
    main()
