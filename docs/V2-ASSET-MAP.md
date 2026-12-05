# Nihonco V2 代码资产目录

以本地 `v2` 的 M5.7 基线 `2eba9a2` 为准。

## Rust 后端

| 文件夹与核心入口 | 职责 |
| --- | --- |
| [`crates/nihonco-core/src/`](../crates/nihonco-core/src) · [`lib.rs`](../crates/nihonco-core/src/lib.rs) | 对外暴露平台无关的业务核心、数据契约和服务入口。 |
| [`crates/nihonco-core/src/service/`](../crates/nihonco-core/src/service) · [`mod.rs`](../crates/nihonco-core/src/service/mod.rs) | `CoreService` 持有后端业务状态，并协调对话、学习、记忆、查词、语音和资源服务。 |
| [`crates/nihonco-core/src/`](../crates/nihonco-core/src) · [`dto.rs`](../crates/nihonco-core/src/dto.rs)、[`traits.rs`](../crates/nihonco-core/src/traits.rs)、[`config.rs`](../crates/nihonco-core/src/config.rs) | 依次定义共享请求、响应和配置类型，约定语音引擎及持久化接口，并管理配置默认值、归一化、校验和读写。 |
| [`crates/nihonco-core/src/storage/`](../crates/nihonco-core/src/storage) · [`mod.rs`](../crates/nihonco-core/src/storage/mod.rs)、[`schema.rs`](../crates/nihonco-core/src/storage/schema.rs) | 管理 SQLite 数据、版本迁移和旧版 V1 数据导入。 |
| [`crates/nihonco-core/src/llm/`](../crates/nihonco-core/src/llm) · [`mod.rs`](../crates/nihonco-core/src/llm/mod.rs) | 管理模型请求、提示词、对话轮次、看屏分析、会话摘要和记忆提取。 |
| [`jp/`](../crates/nihonco-core/src/jp)、[`study/`](../crates/nihonco-core/src/study)、[`data/`](../crates/nihonco-core/src/data) · [`jp/mod.rs`](../crates/nihonco-core/src/jp/mod.rs)、[`study/mod.rs`](../crates/nihonco-core/src/study/mod.rs)、[`data/mod.rs`](../crates/nihonco-core/src/data/mod.rs) | 分别管理日语读音和查词规则、词汇句型练习与复习规则，以及随包学习数据的加载。 |
| [`crates/nihonco-core/src/assets/`](../crates/nihonco-core/src/assets) · [`mod.rs`](../crates/nihonco-core/src/assets/mod.rs)、[`manifest.rs`](../crates/nihonco-core/src/assets/manifest.rs) | 定义通用引擎资源清单，并管理资源扫描、下载和本地导入。 |
| [`crates/nihonco-audio/src/`](../crates/nihonco-audio/src) · [`lib.rs`](../crates/nihonco-audio/src/lib.rs) | 实现核心定义的 ASR、TTS 和分词接口，并处理原生录音与音频转换。 |
| [`crates/app-tauri/src/`](../crates/app-tauri/src) · [`main.rs`](../crates/app-tauri/src/main.rs)、[`lib.rs`](../crates/app-tauri/src/lib.rs) | 启动桌面程序，装配状态、窗口、托盘、快捷键及后台任务，并注册用于生成 TypeScript 绑定的 IPC 契约。 |
| [`crates/app-tauri/src/commands/`](../crates/app-tauri/src/commands) · [`mod.rs`](../crates/app-tauri/src/commands/mod.rs)、[`app.rs`](../crates/app-tauri/src/commands/app.rs)、[`dto.rs`](../crates/app-tauri/src/commands/dto.rs) | 接收桌面 IPC 命令，定义桌面专用请求和响应，并将操作交给 `AppState` 或 `CoreService`。 |
| [`crates/app-tauri/src/runtime/`](../crates/app-tauri/src/runtime) · [`mod.rs`](../crates/app-tauri/src/runtime/mod.rs) | `AppState` 负责配置写入顺序、引擎装配与热切换、桌面资源及数据库备份协调。 |
| [`crates/app-tauri/src/aivis_runtime/`](../crates/app-tauri/src/aivis_runtime) · [`mod.rs`](../crates/app-tauri/src/aivis_runtime/mod.rs)、[`download.rs`](../crates/app-tauri/src/aivis_runtime/download.rs) | 管理 Aivis 官方与兼容下载、引擎安装状态和受管进程的启停。 |
| [`crates/app-tauri/`](../crates/app-tauri) · [`tauri.conf.json`](../crates/app-tauri/tauri.conf.json)、[`capabilities/`](../crates/app-tauri/capabilities) | 定义应用窗口、构建与随包资源，并为各窗口声明可用的 Tauri 能力。 |

## 前端与 UI

| 文件夹与核心入口 | 职责 |
| --- | --- |
| [`web/src/`](../web/src) · [`main.tsx`](../web/src/main.tsx)、[`App.tsx`](../web/src/App.tsx) | 挂载 React 并按 URL hash 进入桌宠、气泡或设置窗口。 |
| [`web/src/`](../web/src) · [`bindings.ts`](../web/src/bindings.ts) | 由 `tauri-specta` 自动生成，向前端提供 Rust 应用命令和共享类型。 |
| [`web/src/pages/pet/`](../web/src/pages/pet) · [`PetPage.tsx`](../web/src/pages/pet/PetPage.tsx) | 装配桌宠、学习卡、会话、录音和语音播放，并由同目录的 Hook 管理各自生命周期。 |
| [`web/src/pages/bubble/`](../web/src/pages/bubble) · [`BubblePage.tsx`](../web/src/pages/bubble/BubblePage.tsx)、[`bubbleProtocol.ts`](../web/src/pages/bubble/bubbleProtocol.ts) | 显示回复、注音和查词结果，并用共享事件协议与桌宠同步内容、预览和重播请求。 |
| [`web/src/pages/settings/`](../web/src/pages/settings) · [`SettingsPage.tsx`](../web/src/pages/settings/SettingsPage.tsx)、[`ResourceCenter.tsx`](../web/src/pages/settings/ResourceCenter.tsx) | 管理设置草稿、分区保存和资源中心的导入、下载及状态展示。 |
| [`web/src/avatar/`](../web/src/avatar) · [`controller.ts`](../web/src/avatar/controller.ts) | 为立绘和 Live2D 渲染器定义共同的挂载、表情和口型控制接口。 |

## 数据、构建与测试夹具

| 文件夹与核心入口 | 职责 |
| --- | --- |
| [`data/`](../data) · [`README.md`](../data/README.md) | 存放随包发布的词表、句型、汉字索引及词义缓存种子。 |
| [`assets/`](../assets) | 存放项目封面和标识素材。 |
| 仓库根目录 · [`Cargo.toml`](../Cargo.toml)，以及 [`web/`](../web) · [`package.json`](../web/package.json) | 分别定义 Rust workspace 和前端构建及依赖入口。 |
| [`scripts/`](../scripts) · [`fetch-runtime.ps1`](../scripts/fetch-runtime.ps1) | 准备 Windows 构建所需的本地引擎运行时资源。 |
| [`crates/nihonco-core/src/`](../crates/nihonco-core/src) · [`test_support.rs`](../crates/nihonco-core/src/test_support.rs) | 给核心单测提供隔离临时目录等共享测试辅助。 |
| [`crates/app-tauri/src/`](../crates/app-tauri/src) · [`test_http.rs`](../crates/app-tauri/src/test_http.rs)，以及 [`aivis_runtime/download/`](../crates/app-tauri/src/aivis_runtime/download) · [`origin_tests.rs`](../crates/app-tauri/src/aivis_runtime/download/origin_tests.rs) | 分别提供桌面回环请求夹具，以及 Aivis 模拟发布页、归档和下载用例。 |
| [`web/tests/`](../web/tests) · [`petLifecycle.test.mjs`](../web/tests/petLifecycle.test.mjs) | 使用 Node 测试与模拟 IPC 验证桌宠录音、会话代数、重播和窗口交互。 |

## 数据流向

- **应用命令**由 React 页面或 Hook 调用 `bindings.ts` 的 `commands`，再经 Rust `commands/` 交给 `AppState` 或 `CoreService`，结果沿 IPC 返回页面。
- **设置写入**从设置草稿经 `commands.updateConfig` 进入 `AppState::write_config`，后端负责有序校验、落盘和更新运行时，页面接收返回配置及更新事件。
- **对话与语音**从桌宠录音经 Rust ASR 形成文本，再由 `CoreService` 请求 LLM 并返回回复，桌宠向气泡发送展示数据并单独请求 TTS。
- **持久数据**经 `CoreService` 调用存储接口，再由 `storage/` 访问 SQLite，桌面备份由 `runtime/` 协调写入锁与数据库检查点。
- **跨窗通信**通过 Tauri 事件传递气泡内容、设置预览、重播请求和状态通知，事件只传递所需数据。

## 禁区

- 禁止前端绕过 `bindings.ts` 手写 `invoke` 调用项目的 Rust 命令，窗口、事件与文件对话框继续使用 Tauri 对应的官方 API。
- 严禁手改 `web/src/bindings.ts`，应先修改 Rust 命令或 DTO，再运行 `cargo test --locked -p app-tauri export_typescript_bindings` 重新生成。
- 禁止 UI 或其他窗口绕过 IPC 直接修改持久配置、数据库、受管资源目录或引擎状态。
- 禁止桌面命令绕过 `AppState::write_config` 单独改配置文件或内存配置，以及绕开数据库写入保护直接更新桌面业务数据。
- 禁止 `nihonco-core` 依赖 Tauri、Windows API 或 React 组件，业务规则应留在核心服务而非复制到前端或命令层。
- 禁止把回环服务器、模拟归档和测试凭据接入生产路径，测试使用隔离配置和临时数据。
