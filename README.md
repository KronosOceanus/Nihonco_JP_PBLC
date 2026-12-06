# Nihonco V2

Nihonco 是 Windows 上的日语学习桌宠，支持语音对话、日语注音与查词、词汇和句型复习，以及立绘和 Live2D 形象。V2 使用 Tauri v2、Rust workspace 和 React/Vite。

当前里程碑 **M5.7**（Git 标签 `v2-m5.7-done`，应用版本 `2.0.0-alpha.0`）。

## Windows x64 构建

准备 Windows PowerShell 5.1（或 PowerShell 7）、Node.js 与 npm、Rust `x86_64-pc-windows-msvc` 工具链、带 C++ 构建工具和 Windows SDK 的 Visual Studio Build Tools，以及 WebView2 Runtime。M5.7 使用 Node.js 26.14.0、npm 11.21.3 和 Rust 1.100.1 验证。

在仓库根目录执行以下命令。[运行时准备脚本](scripts/fetch-runtime.ps1)会下载开发/打包所需的 VOICEVOX Core、ONNX Runtime、Open JTalk 词典、Whisper Vulkan DLL、Lindera IPADIC 及可选测试模型 `15.vvm` 到 `.dev-runtime`（支持 `-SkipVvm` 跳过模型、`-Force` 强制重下）：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\fetch-runtime.ps1
npm.cmd --prefix web ci
& .\web\node_modules\.bin\tauri.cmd build --no-bundle
```

- 上述命令会自动编译前端、构建 `target\release\Nihonco.exe`，并按 [tauri.conf.json](crates/app-tauri/tauri.conf.json) 将 `data\` 学习数据与 4 组核心运行时 DLL 复制到 `target\release\data` 和 `target\release\runtime`。
- 如需同时生成 NSIS 安装包，去掉 `--no-bundle` 运行 `& .\web\node_modules\.bin\tauri.cmd build`。
- 日常开发热重载可在仓库根目录运行 `& .\web\node_modules\.bin\tauri.cmd dev`。
- 若直接运行裸 `cargo build --release --locked -p app-tauri --features tauri/custom-protocol --bin Nihonco`，请先运行 `npm.cmd --prefix web run build` 并手动将根目录 `data\` 复制到 `target\release\data`（Release 模式不会回退读取源码根的 `data\`）。

## 启动与用户数据

独立 Release 可执行文件位于 `target\release\Nihonco.exe`。直接启动即可使用同级的 `data\` 与 `runtime\`；如需复用 `.dev-runtime` 中的词典或测试模型，可先指向 `.dev-runtime`：

```powershell
$env:NIHONCO_RUNTIME_DIR = (Resolve-Path -LiteralPath '.\.dev-runtime').Path
.\target\release\Nihonco.exe
```

用户配置、SQLite 数据库及已下载资源统一保存在 `%APPDATA%\jp.nihonco.desktop\`。大型语音模型（`.vvm` / Whisper / ReazonSpeech / AivisSpeech）、词典归档、Live2D 模型与 `live2dcubismcore.min.js` 均不随包分发；启动后请从系统托盘打开设置填写模型服务，并在资源中心按需下载或拖入本地资产。

## 验证与门禁

```powershell
cargo check -p nihonco-core --no-default-features
cargo test --locked --workspace
cargo clippy --workspace --all-targets -- -D warnings
npm.cmd --prefix web run typecheck
$webTestFiles = @(Get-ChildItem -LiteralPath '.\web\tests' -Filter '*.test.mjs' -File |
    Select-Object -ExpandProperty FullName)
node --experimental-strip-types --test @webTestFiles
```

修改 Rust IPC 命令或 DTO 后，使用以下命令重新生成 [web/src/bindings.ts](web/src/bindings.ts)（禁止手改）：

```powershell
cargo test --locked -p app-tauri export_typescript_bindings
```

## 文档与许可

- 模块职责、资产边界与禁区见 [代码资产目录](docs/V2-ASSET-MAP.md)。
- 后台服务、调用链与窗口协作见 [V2 架构地图](ARCHITECTURE.md)。
- 项目许可证见 [LICENSE](LICENSE)，第三方组件和资产条款见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
