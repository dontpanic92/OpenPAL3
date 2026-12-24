# 参与 OpenPAL3 的项目开发

## 新的功能需求与 Bug 反馈

如果您有新的功能想法、或是发现了新的 Bug，可以提交新的 Issue 反馈。但在提交 Issue 之前，请确保其他人之前没有开启过相同的 Issue。

## 贡献代码

### 前提条件

如果希望为 OpenPAL3 贡献代码，您需要满足以下条件：

- 我没有在大宇集团旗下公司（例如上海软星、北京软星）工作过
- 我没有看过《仙剑奇侠传三》的内部资料，包括程序源代码、未公开的内部文档等
- 我同意使用 GPL 3.0 协议开放我贡献的代码，并保证我的代码与 GPL 3.0 协议相容

### 开发指南

1. 按照首页上的构建指南在本地搭建构建环境
1. 由于引擎也是从头做的，目前也是按需添加功能，因此在开发过程中很有可能会需要添加修改引擎代码。引擎的代码仓库在 [dontpanic92/radiance](https://github.com/dontpanic92/radiance)
1. [Projects 页面](https://github.com/dontpanic92/OpenPAL3/projects) 里有一些创建好的工作任务。找到想做的工作后，提交一个新的 Issue 来跟踪这项工作的进展
   - 如果您有自己想实现的功能、或是想修的 Bug，请直接提交新的 Issue
1. 代码完成后，提交一个新的 Pull Request

### Rust 代码格式

在仓库根目录使用 stable 工具链格式化（如未安装 rustfmt，先运行
`rustup component add rustfmt --toolchain stable`）：

```sh
cargo +stable fmt --all -- --config-path rustfmt.toml
cargo +stable fmt --all -- --config-path rustfmt.toml --check
```

请保留 `--config-path`：`--all` 也会处理本地路径依赖，显式指定配置可让整个工作区
统一使用根配置。CI 在 Windows、Linux 和 macOS 上使用同一份根配置检查。
根配置和 `.gitattributes` 让本仓库的 Rust 源文件在格式化和 Git 检出时都使用 LF。
`.gitattributes` 不影响子模块。Windows 上若启用了 `core.autocrlf=true`，
请使用 `git -c core.autocrlf=false clone --recursive <仓库地址>` 克隆，
或在首次初始化子模块时运行 `git -c core.autocrlf=false submodule update --init --recursive`。
