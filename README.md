# Nihonco V2

Nihonco 是 Windows 上的日语学习桌宠，支持语音对话、日语注音与查词、词汇和句型复习，以及立绘和 Live2D 形象。V2 使用 Tauri、Rust 和 React。

当前里程碑 **M5.7**（Git 标签 `v2-m5.7-done`），应用版本 `2.0.0-alpha.0`。

## Windows x64 构建

准备 PowerShell 7、Node.js 和 npm、Rust 的 `x86_64-pc-windows-msvc` 工具链、带 C++ 构建工具和 Windows SDK 的 Visual Studio Build Tools，以及 WebView2 Runtime。M5.7 使用 Node.js 26.14.0、npm 11.21.3 和 Rust 1.100.1 验证。

在仓库根目录运行以下命令。[运行时准备脚本](scripts/fetch-runtime.ps1)会把本地引擎需要的文件放到 `.dev-runtime`。

```powershell
pwsh -NoProfile -File .\scripts\fetch-runtime.ps1
npm.cmd --prefix web ci
npm.cmd --prefix web run build
cargo build --release --locked -p app-tauri --features tauri/custom-protocol --bin Nihonco
```

## 启动

Release 可执行文件位于 `target\release\Nihonco.exe`。从源码目录启动时，将引擎运行时指向准备好的 `.dev-runtime`，并保留构建时复制到可执行文件旁的 `data` 目录。

```powershell
$env:NIHONCO_RUNTIME_DIR = (Resolve-Path -LiteralPath '.\.dev-runtime').Path
.\target\release\Nihonco.exe
```

启动后从托盘打开设置，在设置中填写模型服务，在资源中心安装所用的语音模型或导入 Live2D 资源。

## 验证与代码入口

```powershell
cargo test --locked --workspace
$webTestFiles = @(Get-ChildItem -LiteralPath '.\web\tests' -Filter '*.test.mjs' -File |
    Select-Object -ExpandProperty FullName)
node --experimental-strip-types --test @webTestFiles
```

模块职责、数据流和修改边界见[代码资产目录](docs/V2-ASSET-MAP.md)，后台服务与窗口交互见 [V2 架构地图](ARCHITECTURE.md)。

项目许可证见 [LICENSE](LICENSE)，第三方组件和资产条款见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
