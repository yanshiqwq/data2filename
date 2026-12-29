# Data2Filename

Data2Filename 2.0 is a Rust library and CLI that stores one file's bytes in a set of ordinary zero-byte files. The recovery data is entirely in their names. D2F2 is the only format supported by the new code; the 2021 BAT files and their original notes remain below.

## Build and use

Use Rust 1.85 or newer:

    cargo build --release --locked
    cargo run --release --locked -- encode cat.png ./box --dry-run
    cargo run --release --locked -- encode cat.png ./box
    cargo run --release --locked -- inspect ./box
    cargo run --release --locked -- decode ./box ./restored.png

The output directory for encode must be new. Dry-run reads the source to calculate its BLAKE3 digest and exact file count, but does not create the output directory. Each encoded file is created as a zero-byte regular file. You can copy only the names into a fresh directory, in any order, and decode from that directory. Decode writes to the explicit destination only after checking the reconstructed length and BLAKE3 digest, and refuses to replace an existing path.

Inspect reports the dataset ID, original name and size when its metadata is complete, missing sequence ranges, duplicate sequences, and validation issues. It does not recurse into subdirectories or follow symlinks. The stored basename is for display only; it is never treated as an output path.

If encode fails after it has created the new output directory, the CLI reports that the directory may be incomplete and leaves it in place. Inspect it before deciding whether to remove it. Decode does use a temporary file beside its destination; it removes that temporary output on failure and installs it only after verification.

## D2F2 limits

Each filename is at most 200 ASCII bytes and carries up to 92 payload bytes. Eight decimal digits limit a data set to 99,999,999 data blocks, or 9,199,999,908 original bytes (about 8.57 GiB). Metadata is limited to 1 MiB. The file-count limit is usually reached long before the byte limit becomes convenient: zero-byte files still use directory entries and filesystem metadata. Core D2F2 stores raw bytes; compression and redundancy are separate extensions.

See the [D2F2 format and fixed vector](FORMAT.md), [dependency and design research](docs/RESEARCH.md), and [the original 2.0 issue](https://github.com/yanshiqwq/data2filename/issues/2).

## Verification and sample throughput

Run the library and actual CLI checks with:

    cargo fmt --all -- --check
    cargo test --locked --all-targets

The CLI test encodes 102 pseudorandom data blocks, copies only their filenames, and decodes the new directory. It also covers empty and boundary-sized files, missing blocks, duplicate sequences, valid-Base32 filename tampering, mixed datasets, no-overwrite behavior, and a Unix directory symlink.

To repeat a small end-to-end measurement after building the release binary:

    python3 scripts/smoke_benchmark.py target/release/d2f --size-mib 1

One run in this workspace used Debian 13 x86_64 on an AMD EPYC 9V74 and Rust 1.101.0. A deterministic 1 MiB pseudorandom file produced 11,399 zero-byte files; the CLI measured encode at 1.308 s (0.76 MiB/s) and decode at 0.379 s (2.64 MiB/s). Wall time including process startup was 1.698 s end to end (0.59 MiB/s). Repeated runs on this shared overlay filesystem varied, so these are one observed run rather than a hardware-independent promise.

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
