# Data2Filename v2 选型与验收依据

范围是 [Issue #2](https://github.com/yanshiqwq/data2filename/issues/2) 的本地单文件格式与后续可选功能。本文记录设计依据，具体字节布局和固定向量以仓库格式文档为准。所有恢复信息都在普通文件的名字中，所有编码文件的内容长度均为零。换目录、丢弃时间戳、打乱顺序后仍须恢复。目录项、inode 或文件记录仍会占用存储。

## 同类实现

|项目|有用的经验|取舍|
|---|---|---|
|2021 年 [README](https://github.com/yanshiqwq/data2filename/blob/ead8efcf21c38264b1f28ee12f23f52f9ada9a66/README.md)、[编码器](https://github.com/yanshiqwq/data2filename/blob/ead8efcf21c38264b1f28ee12f23f52f9ada9a66/encodefile.bat)、[解码器](https://github.com/yanshiqwq/data2filename/blob/ead8efcf21c38264b1f28ee12f23f52f9ada9a66/decodefile.bat)|空文件名分块，原名、索引、摘要也写进名字。|保留历史。固定 235 字符的 Base64 载荷未统一计算完整名字，按下划线拆原名会丢信息，按目录排序也不能保证数值顺序。v2 独立实现。|
|[InFileNameWeTrust](https://github.com/Nicolas-Prevot/InFileNameWeTrust)|Python、zlib、Windows BMP 高基数编码、数字前缀、分段。|跨卷大小写、规范化和字节计量都需要单独验证。README 和 [pyproject.toml](https://github.com/Nicolas-Prevot/InFileNameWeTrust/blob/HEAD/pyproject.toml) 未见授权声明，根目录 LICENSE 查询返回 404。仅作设计对照。|
|[WIAN](https://github.com/andrew0x4c/wian)|用目录树加快按块寻址，支持追加和截断。|[GPLv3](https://github.com/andrew0x4c/wian/blob/HEAD/LICENSE)，未移植代码。若以后分目录，每个叶文件仍要独立携带全局序号，平铺重建后也能恢复。|
|[ZERO BOOKMARK](https://github.com/Masato-Nasu/ZERO-BOOKMARK)|将 URL 写进单个 0 B 文件名，支持从界面选取。|只能恢复 URL，无法离线恢复网页内容。未确认代码许可，仅作交互参考。|

## 库与许可

以下是核对过的候选版本，发布时应按具体锁文件和构建目标复核传递依赖、随附的原生代码及许可文本。

|用途|许可依据|实际接口与限制|
|---|---|---|
|CLI|[clap 4.6.10](https://docs.rs/crate/clap/4.6.10/source/Cargo.toml) MIT OR Apache-2.0|启用 derive，[Parser 和 Subcommand](https://docs.rs/clap/latest/clap/_derive/_tutorial/index.html) 分发 encode、inspect、decode，dry-run 走同一规划函数。路径用 PathBuf。|
|文件名|[data-encoding 2.12.0](https://docs.rs/crate/data-encoding/2.12.0/source/Cargo.toml) MIT|[BASE32_NOPAD](https://docs.rs/data-encoding/latest/data_encoding/constant.BASE32_NOPAD.html) 使用 A–Z 和 2–7。调用 [encode_len、encode、decode](https://docs.rs/data-encoding/latest/data_encoding/struct.Encoding.html)，拒绝非法尾位、填充、非规范大小写。|
|完整性|[blake3 1.8.9](https://docs.rs/crate/blake3/1.8.9/source/Cargo.toml) CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception|[Hasher::new、update、finalize](https://docs.rs/blake3/latest/blake3/struct.Hasher.html) 增量计算原文摘要。元数据也要校验，防止只改原名就被接受。无密钥摘要不提供来源认证，文件名可泄露原文。|
|交付|[tempfile 3.27.0](https://docs.rs/crate/tempfile/3.27.0/source/Cargo.toml) MIT OR Apache-2.0|[NamedTempFile::new_in 和 persist_noclobber](https://docs.rs/tempfile/latest/tempfile/struct.NamedTempFile.html#method.persist_noclobber) 在目标父目录暂存，校验成功后交付，目标已存在时失败。个别平台可能留下额外硬链接，避免承诺全平台原子清理。|
|压缩|[zstd 0.13.3](https://github.com/gyscos/zstd-rs/blob/v0.13.3/Cargo.toml) MIT，[0.14.6](https://docs.rs/crate/zstd/0.14.6/source/Cargo.toml) BSD-3-Clause，[上游 C 库](https://github.com/meta/zstd#license) BSD OR GPLv2|可选依赖。[写流 Encoder](https://docs.rs/zstd/latest/zstd/stream/write/struct.Encoder.html) 显式 finish 检查错误。[读流 Decoder](https://docs.rs/zstd/0.13.3/zstd/stream/read/struct.Decoder.html#method.window_log_max) 限制窗口，并另限实际解压字节。随包核对 zstd-sys 和原生 BSD 声明。|
|缺块恢复|[reed-solomon-erasure 6.0.0](https://docs.rs/crate/reed-solomon-erasure/6.0.0/source/Cargo.toml) MIT|[galois_8](https://docs.rs/reed-solomon-erasure/latest/reed_solomon_erasure/galois_8/struct.Field.html#associatedconstant.ORDER) 每组数据与校验分片之和至多 256。[ReedSolomon::new、encode、reconstruct_data](https://docs.rs/reed-solomon-erasure/latest/reed_solomon_erasure/struct.ReedSolomon.html) 使用等长分片，尾块补零后按记录长度截断。[需另行检测损坏](https://docs.rs/reed-solomon-erasure/latest/reed_solomon_erasure/)，不得把篡改默认为可修复。|
|并发|[rayon 1.12.0](https://docs.rs/crate/rayon/1.12.0/source/Cargo.toml) MIT OR Apache-2.0|[ThreadPoolBuilder::num_threads](https://docs.rs/rayon/latest/rayon/struct.ThreadPoolBuilder.html#method.num_threads) 配合局部 [pool.install](https://docs.rs/rayon/latest/rayon/struct.ThreadPool.html#method.install)。以固定批次写，先测单线程，限制待写任务和文件句柄。|

## 跨平台和失败路径

- [ext4](https://docs.kernel.org/filesystems/ext4/directory.html) 单个名字上限为 255 字节。[Windows](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file) 有保留字符和设备名，[路径上限](https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation) 还受父目录和长路径支持影响。[APFS](https://developer.apple.com/library/archive/documentation/FileManagement/Conceptual/APFS_Guide/FAQ/FAQ.html) 默认可忽略大小写和规范化差异。统一大写 ASCII 加连字符，按完整名字计费。若预算 200、头部 52，每块 92 B 需 148 个 Base32 字符，93 B 需 149 个。深路径仍可能失败。
- 数据和元数据都带版本、数据集 ID、类型、数值序号与总数。在头部标明总数便于首片缺失时诊断。同组计数一致，元数据记录原名、字节数、块数、编码、原文摘要。原名仅转义显示。空输入仅产生元数据。未知版本和未知扩展明确拒绝。
- 借助 [DirEntry::metadata](https://doc.rust-lang.org/std/fs/struct.DirEntry.html#method.metadata) 检查普通空文件，无需读取内容。拒绝目录内链接和特殊文件。新建输出目录及 [create_new](https://doc.rust-lang.org/std/fs/struct.OpenOptions.html#method.create_new) 防止覆盖。目录父级需可信且操作期间稳定。清理时避免递归删除不属于本次操作的目录。
- 严格上限和检查算术要先于按声明计数分配、循环或定位。可用位图记录已见序号，按偏移写临时输出，最终顺读核验长度和摘要。缺块以压缩区间报告。inspect 应说明是否校验了原文。两遍读取的编码器须检查期间原文件是否变化。
- 自适应压缩可用计数写入器测量压缩后文件数，dry-run 不创建临时文件。只有净减少文件数时才选压缩。元数据存储压缩方式、传输长度、冗余参数；压缩后分组纠删，恢复时逆序。明确元数据是否受保护。对损坏、越界、超出冗余或混入数据集均不可交付。
- 真实入口验收包括 0、1、分片边界前后、随机二进制、中文及带空格和标点的长原名。至少 101 个数据块仅凭名字打乱重建。删块、篡改、重号、混箱、非空、链接和目标已存在分别检查错误、目标和残留。以 release 构建按 Instant 报原文字节数、总文件数、端到端时长和吞吐，标注系统与存储条件。

## 可选桌面入口和制品

独立 Python [Tkinter](https://docs.python.org/3/library/tkinter.html#threading-model) 界面通过 [subprocess 参数列表](https://docs.python.org/3/library/subprocess.html) 调用同包绝对路径的 d2f，避免 shell 和工作目录搜索。原生文件对话框选源、输出父目录与新名字。工作线程执行命令，主线程消费结果。无界面测试之外还要在有显示环境触发按钮跑真实往返。脚本发行需 Python 与 Tk，若捆绑解释器，可分系统使用 [PyInstaller](https://pyinstaller.org/en/stable/) 并核对[许可例外](https://pyinstaller.org/en/stable/license.html)及所带运行时声明。GUI、扩展和平台打包独立验收。先准备可复验的 CI 制品与校验和，正式发布另行确认。
