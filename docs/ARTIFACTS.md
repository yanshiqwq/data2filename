# Data2Filename 制品许可复核

在仓库根目录执行，使用仓库内的 `scripts/generate-notices.py`。为每种制品使用新的预备目录，保持 Cargo 与 rustc 工具链、目标和特性与实际发行构建一致。默认推断本机目标。核心版省略两处 `--features extensions`。

```sh
cargo fetch --locked
cargo build --locked --release --features extensions
python3 scripts/generate-notices.py staging/notices --features extensions
python3 scripts/package_artifact.py --binary-dir target/release --notices-dir staging/notices --output-dir staging/out
python3 tests/artifact_smoke.py staging/out
```

打包时包含 staging 下全部生成文件。当前 Rust 工具链生成 `THIRD-PARTY-NOTICES.txt` 和 `RUST-STDLIB.html`，旧 Rust 工具链使用 `RUST-*.txt`。交叉编译时，在构建和脚本调用都加 `--target TARGET`。脚本要求事先完整获取锁定依赖，生成阶段离线。按 [Cargo tree](https://doc.rust-lang.org/cargo/commands/cargo-tree.html) 的 normal,build 图选择 crate，再用 [Cargo metadata](https://doc.rust-lang.org/cargo/commands/cargo-metadata.html) 查对应许可及文件。这样覆盖过程宏、原生编译相关依赖和构建机专有包。仅筛选目标平台的 metadata 可能遗漏构建机专有包。

## 检查结果

- 核心锁 SHA-256 为 `56f00bd80cbb94e8e2d0e2f6708cc21d8ea3c1e1c71a3c85a3d2576e419fca80`。
- 扩展锁 SHA-256 为 `98268f5f5f4a5daae1fe893fd44ea28eed635e2b1e9e44eb8bb54601aca13ed5`。在独立目录用相同 Cargo.toml 与 Cargo.lock 编译空入口，读取 Linux Cargo compiler-artifact，56 个注册表包与清单完全一致。实际 CLI 功能由独立测试验证。下表是 Linux 主机按目标生成的包数，其他原生构建机可能因构建依赖不同而变化。

|目标|核心|extensions|
|---|---:|---:|
|x86_64-unknown-linux-gnu|37|56|
|x86_64-pc-windows-msvc|39|60|
|x86_64-apple-darwin|37|56|
|aarch64-apple-darwin|36|55|

[MIT](https://spdx.org/licenses/MIT.html) 采用 crate 随附原文，unicode-ident 同时附 [Unicode](https://www.unicode.org/license.txt) 声明。BLAKE3 和 constant_time_eq 选择其 CC0 分支。reed-solomon-erasure 6.0.0 的 MIT 原文包含四组版权声明。libm 的完整 LICENSE.txt 保留第三方说明。Rust 标准库声明取自当前 rustc sysroot。

Cargo.toml 中 zstd 0.13.3 实际解析为 0.13.6。zstd 0.13.6 和 zstd-safe 7.4.2 均为 [BSD-3-Clause](https://spdx.org/licenses/BSD-3-Clause.html)。zstd-sys 2.2.1+zstd.1.6.0 同时包含 BSD-3-Clause 和 BSD-2-Clause。附带其 LICENSE、LICENSE.BSD-2-Clause、LICENSE.BSD-3-Clause、[原生库 BSD](https://github.com/meta/zstd/blob/dev/LICENSE) 及 xxHash、threading、divsufsort 的许可头。生成脚本不引入实现代码。

发布用锁文件、目标、工具链、特性或原生库来源变化时重新核对。脚本覆盖当前 Cargo 依赖与 Rust 标准库，单独捆绑 Python/Tk、安装程序或外部 DLL 需另行审计。历史 BAT 随附二进制不在 v2 运行时依赖中，制品应明确选取 v2 文件。项目本身无声明授权，第三方清单不为项目指定许可证。

## CI 制品行为

`.github/workflows/artifacts.yml` 在 PR、推送到 master 和手动 `workflow_dispatch` 时为 Linux、macOS、Windows 分别原生构建。每个平台生成自己的 Cargo/Rust notices，把 CLI 与同目录的 `d2f_gui.py`、README、格式说明和 notices 装进 ZIP，并附 LF 行结束符的 SHA-256 sidecar。CI 解压后校验清单和哈希，调用打包后的 CLI 做 `encode`、`inspect`、从只含文件名的目录恢复缺失 D/P 的 `decode` 往返。GitHub artifact 保留 7 天供 PR 复核；该 workflow 只构建和上传临时 artifact，不创建 tag 或正式 Release。
