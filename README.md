# Data2Filename

Data2Filename 2.0 is a Rust library and CLI that stores one file's bytes in a set of ordinary zero-byte files. The recovery data is entirely in their names. D2F2 is the only format supported by the new code; the 2021 BAT files and their original notes remain below.

## Build and use

### Downloaded platform bundle

After extracting a CI artifact, the executable and `d2f_gui.py` are in the same directory. Run `./d2f encode input.bin ./box` on Linux or macOS, or `./d2f.exe encode input.bin box` in Windows PowerShell. Start the desktop window with `python3 d2f_gui.py` or `py d2f_gui.py`; Python 3 with Tk is required. Bundled CLIs include adaptive compression and Reed–Solomon support. Third-party and Rust notices are in `THIRD-PARTY-NOTICES/`.

Use Rust 1.85 or newer:

    cargo build --release --locked
    cargo run --release --locked -- encode cat.png ./box --dry-run
    cargo run --release --locked -- encode cat.png ./box
    cargo run --release --locked -- inspect ./box
    cargo run --release --locked -- decode ./box ./restored.png

The output directory for encode must be new. Dry-run reads the source to calculate its BLAKE3 digest and exact file count, but does not create the output directory. Each encoded file is created as a zero-byte regular file. You can copy only the names into a fresh directory, in any order, and decode from that directory. Decode writes to the explicit destination only after checking the reconstructed length and BLAKE3 digest, and refuses to replace an existing path.

Inspect reports the dataset ID, original name and size when its metadata is complete, missing sequence ranges, duplicate sequences, and validation issues. It does not recurse into subdirectories or follow symlinks. The stored basename is for display only; it is never treated as an output path.

If encode fails after it has created the new output directory, the CLI reports that the directory may be incomplete and leaves it in place. Inspect it before deciding whether to remove it. Decode stages stored data beside its destination and uses a temporary parity spool when needed; compressed sets also get a temporary decompressed output. These files are removed on failure, and the destination is installed only after verification.

## Optional compression and redundancy

Build the optional zstd and Reed–Solomon features with:

    cargo build --release --locked --features extensions

Adaptive compression and 8+2 block parity can be combined:

    cargo run --release --locked --features extensions -- encode large.bin ./box --compress --redundancy 8:2

`--compress` streams a zstd level 3 candidate and selects it only when the complete metadata, data, and parity output uses fewer names than raw encoding. A dry-run sends the candidate through a counting and hashing sink and does not create a temporary file. A real compression run uses a temporary compressed spool while encoding. `--redundancy K:M` writes M parity names for each K data names. Decode can recover up to M missing data or parity names in each stripe. Inspect still reports missing names; decode checks whether each stripe can be recovered and verifies every present parity block. Compressed data includes a stored-byte digest in metadata and is decompressed with a 128 MiB maximum zstd window and the recorded original-length limit.

Feature switches are independent: `--features compression`, `--features parity`, or `--features extensions` for both. Builds without a required feature report an unsupported-format error.

## Desktop front end

The optional Tk interface calls the same CLI executable. Build the CLI, then launch:

    python3 gui/d2f_gui.py --cli target/release/d2f

On Windows, point `--cli` at `target/release/d2f.exe`. The window lets you choose a source, choose the parent directory and new box name, run a dry-run or encode, inspect a box, and decode to a path you choose. The result area shows the CLI output and states that decode leaves an existing destination untouched. Compression and parity are available when the selected CLI was built with the optional features.

## D2F2 limits

Each filename is at most 200 ASCII bytes and carries up to 92 payload bytes. Eight decimal digits limit each block kind to 99,999,999 blocks. Raw data can carry up to 9,199,999,908 bytes (about 8.57 GiB); metadata is limited to 1 MiB. Parity counts and all multiplication are checked. The file-count limit is usually reached long before the byte limit becomes convenient: zero-byte files still use directory entries and filesystem metadata.

See the [D2F2 format and fixed vector](FORMAT.md), [dependency and design research](docs/RESEARCH.md), and [the original 2.0 issue](https://github.com/yanshiqwq/data2filename/issues/2).

## Verification and sample throughput

Run the library and actual CLI checks with:

    cargo fmt --all -- --check
    cargo test --locked --all-targets
    cargo test --locked --all-targets --features extensions

The core CLI test encodes 102 pseudorandom data blocks, copies only their filenames, and decodes the new directory. It also covers empty and boundary-sized files, missing blocks, duplicate sequences, valid-Base32 filename tampering, mixed datasets, no-overwrite behavior, and a Unix directory symlink. Extension tests exercise actual CLI compression and parity recovery, parity tampering, unrecoverable stripes, adaptive raw fallback, and a dry-run with no writable temp directory.

To repeat a small end-to-end measurement after building the release binary:

    python3 scripts/smoke_benchmark.py target/release/d2f --size-mib 1
    python3 scripts/smoke_benchmark.py target/release/d2f --size-mib 1 --compress --redundancy 8:2
    python3 scripts/smoke_benchmark.py target/release/d2f --size-mib 1 --compress --redundancy 8:2 --pattern repeated

One run in this workspace used Debian 13 x86_64 on an AMD EPYC 9V74 and Rust 1.101.0. A deterministic 1 MiB pseudorandom file produced 11,399 zero-byte files; the CLI measured encode at 1.308 s (0.76 MiB/s) and decode at 0.379 s (2.64 MiB/s). Wall time including process startup was 1.698 s end to end (0.59 MiB/s). Repeated runs on this shared overlay filesystem varied, so these are one observed run rather than a hardware-independent promise.

The optional codec build on the same workspace encoded a 1 MiB repeated-byte sample with `--compress --redundancy 8:2` into 5 zero-byte files (50 stored bytes, 2 parity blocks). One run measured 0.011 s encode, 0.014 s decode, and 0.025 s end to end including process startup (39.85 MiB/s). These results measure highly compressible input; they do not predict random-input compression. Tiny-file-count results vary with process startup and shared-host load.

## 2021 archive

### Original Data2Filename notes

~~一个屑初中生瞎写的阴间程序()~~

灵感来源: https://www.bilibili.com/video/BV19v4y1f7zC

这个工具可以把任何文件的数据存放在亿个文件的文件名里,所以不会占用任何空间(?

原UP是这么说的:  

> 视频中有提到向三个网盘反馈这个现象，没有得到有意义的回复（也有可能是途径不对），所以我认为网盘方面已经做了有关的限制。

所以不要想着把这堆文件存在网盘里了哦.而且,转换速度40KB/s警告(

## [最新] v1.2.3 版本日志

\+ 修复了可以加密文件夹或解密文件的BUG  
\+ 优化速度及进度显示  

### v1.2.2 版本日志

\-&ensp;修改base64引擎为msys64的base64.exe  
\+ 编码速度113KB/s->170KB/s  
\+ 解码速度204KB/s->331KB/s  
\+ 修复了MD5校验错误的BUG  
\+ 修复了文件解码错误导致文件损坏的BUG  
\+ 优化速度及进度显示  

### v1.2.1 版本日志

\-&ensp;修改字符串替换引擎为msys64的sed.exe  
\+ 编码速度78KB/s->113KB/s  

### v1.2 版本日志

\-&ensp;修改base64引擎为msys64的basenc.exe  
\+ 编码速度40KB/s->78KB/s  
\+ 解码速度79KB/s->204KB/s  
\+ 生成数量21F/KB->5F/KB
\+ 单文件数据量0.074KB/F->0.234KB/F
× 无法向下兼容  
× 性能仍然偏低  

### v1.1 版本日志

\-&ensp;修改base64引擎为msys64的base64.exe  
\-&ensp;修改index文件、filename文件、hash文件的后缀名为.encode  
\+ 支持64MB以上的文件  
\+ 编码速度33KB/s->40KB/s  
\+ 解码速度7KB/s->79KB/s  
\+ 优化了文件大小的显示  
\+ 优化了约需时间的显示  
× 无法向下兼容  
× 性能仍然偏低  

### v1.0版本日志

\+ 支持修改文件夹名  
\+ 支持校验哈希  
× 不支持文件恢复  
× 文件大小上限64MB左右
