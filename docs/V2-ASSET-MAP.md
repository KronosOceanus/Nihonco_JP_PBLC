# Nihonco V2 代码资产目录

以本地 `v2` 当前分支（基于 M5.7 标签 `v2-m5.7-done` `2eba9a2` 及后续本地 Aivis 兼容目录与 Live2D 启动优化）为准。

## Rust 后端

| 文件夹与核心入口 | 职责 |
| --- | --- |
| [`crates/nihonco-core/src/`](../crates/nihonco-core/src) · [`lib.rs`](../crates/nihonco-core/src/lib.rs)、[`error.rs`](../crates/nihonco-core/src/error.rs) | 对外暴露平台无关的业务核心、统一错误类型、数据契约和服务入口（`--no-default-features` 可独立编译）。 |
| [`crates/nihonco-core/src/service/`](../crates/nihonco-core/src/service) · [`mod.rs`](../crates/nihonco-core/src/service/mod.rs) | `CoreService` 持有后端业务状态，按 `chat` / `voice` / `study` / `lookup` / `memory` / `resources` / `screen_peek` / `fallback` 协调业务服务。 |
| [`crates/nihonco-core/src/`](../crates/nihonco-core/src) · [`dto.rs`](../crates/nihonco-core/src/dto.rs)、[`traits.rs`](../crates/nihonco-core/src/traits.rs)、[`config.rs`](../crates/nihonco-core/src/config.rs)、[`voice_director.rs`](../crates/nihonco-core/src/voice_director.rs) | 定义共享请求/响应与配置契约、语音与持久化 Trait、配置归一化/校验/读写，以及情绪/语速/语气语音导演规则。 |
| [`crates/nihonco-core/src/storage/`](../crates/nihonco-core/src/storage) · [`mod.rs`](../crates/nihonco-core/src/storage/mod.rs)、[`schema.rs`](../crates/nihonco-core/src/storage/schema.rs)、[`v1_import.rs`](../crates/nihonco-core/src/storage/v1_import.rs) | 管理 SQLite 数据、严格校验的增量迁移（当前 v3）和原子化旧版 V1 数据导入。 |
| [`crates/nihonco-core/src/llm/`](../crates/nihonco-core/src/llm) · [`mod.rs`](../crates/nihonco-core/src/llm/mod.rs) | 管理模型客户端、提示词、对话轮次、看屏分析、词义补充、会话摘要压缩与记忆提取/隐私边界。 |
| [`jp/`](../crates/nihonco-core/src/jp)、[`study/`](../crates/nihonco-core/src/study)、[`data/`](../crates/nihonco-core/src/data) · [`jp/mod.rs`](../crates/nihonco-core/src/jp/mod.rs)、[`speech-readings.json`](../crates/nihonco-core/src/jp/speech_text/speech-readings.json)、[`study/mod.rs`](../crates/nihonco-core/src/study/mod.rs)、[`data/mod.rs`](../crates/nihonco-core/src/data/mod.rs) | 分别管理日语读音/口语朗读词表/查词规则、词汇句型练习与 SRS 复习规则，以及随包学习数据的加载。 |
| [`crates/nihonco-core/src/assets/`](../crates/nihonco-core/src/assets) · [`mod.rs`](../crates/nihonco-core/src/assets/mod.rs)、[`manifest.rs`](../crates/nihonco-core/src/assets/manifest.rs) | 定义通用引擎资源清单，并管理资源扫描、下载校验和本地导入。 |
| [`crates/nihonco-audio/src/`](../crates/nihonco-audio/src) · [`lib.rs`](../crates/nihonco-audio/src/lib.rs) | 实现核心定义的 ASR（ReazonSpeech / Whisper / Cloud）、TTS（VOICEVOX / HTTP-Aivis / Cloud / 声音克隆）和 Lindera 分词接口，并处理原生录音、回环采集与 WAV 后处理。 |
| [`crates/app-tauri/src/`](../crates/app-tauri/src) · [`main.rs`](../crates/app-tauri/src/main.rs)、[`lib.rs`](../crates/app-tauri/src/lib.rs) | 启动桌面程序，装配状态与后台任务，并注册用于生成 TypeScript 绑定的 IPC 契约。 |
| [`crates/app-tauri/src/commands/`](../crates/app-tauri/src/commands) · [`mod.rs`](../crates/app-tauri/src/commands/mod.rs)、[`app.rs`](../crates/app-tauri/src/commands/app.rs)、[`dto.rs`](../crates/app-tauri/src/commands/dto.rs) | 接收桌面 IPC 命令（`app`/`assets`/`audio`/`chat`/`live2d`/`study`/`aivis`/`voice_clone`），定义桌面专用 DTO 并转交 `AppState` 或 `CoreService`。 |
| [`crates/app-tauri/src/runtime/`](../crates/app-tauri/src/runtime) · [`mod.rs`](../crates/app-tauri/src/runtime/mod.rs) | `AppState` 按 `voice` / `assets` / `live2d` / `backup` 协调配置写入顺序、引擎装配热切换、资源目录与数据库检查点备份。 |
| [`crates/app-tauri/src/aivis_runtime/`](../crates/app-tauri/src/aivis_runtime) · [`mod.rs`](../crates/app-tauri/src/aivis_runtime/mod.rs)、[`download.rs`](../crates/app-tauri/src/aivis_runtime/download.rs)、[`process.rs`](../crates/app-tauri/src/aivis_runtime/process.rs)、[`models.rs`](../crates/app-tauri/src/aivis_runtime/models.rs)、[`compatibility.rs`](../crates/app-tauri/src/aivis_runtime/compatibility.rs)、[`provenance.rs`](../crates/app-tauri/src/aivis_runtime/provenance.rs) | 管理 Aivis 官方/镜像/兼容下载、来源校验、本地兼容目录检测、模型清单和受管引擎进程启停。 |
| [`crates/app-tauri/src/`](../crates/app-tauri/src) · [`screen_peek.rs`](../crates/app-tauri/src/screen_peek.rs)、[`memory_scheduler.rs`](../crates/app-tauri/src/memory_scheduler.rs)、[`live2d.rs`](../crates/app-tauri/src/live2d.rs) | 桌面专用核心子系统：Win32 窗口枚举与截屏（含 `windows.rs`/`jpeg.rs`）、后台会话摘要与记忆调度器、Live2D 模型库与 Cubism Core 显式安装管理。 |
| [`crates/app-tauri/src/`](../crates/app-tauri/src) · [`window.rs`](../crates/app-tauri/src/window.rs)、[`window/drag.rs`](../crates/app-tauri/src/window/drag.rs)、[`shortcuts.rs`](../crates/app-tauri/src/shortcuts.rs)、[`tray.rs`](../crates/app-tauri/src/tray.rs)、[`single_instance.rs`](../crates/app-tauri/src/single_instance.rs) | 桌面壳层设施：多窗口定位与气泡跟随、自定义拖曳、全局快捷键与按键录音、系统托盘菜单以及单实例锁。 |
| [`crates/app-tauri/`](../crates/app-tauri) · [`tauri.conf.json`](../crates/app-tauri/tauri.conf.json)、[`build.rs`](../crates/app-tauri/build.rs)、[`capabilities/`](../crates/app-tauri/capabilities)、[`icons/`](../crates/app-tauri/icons) | 定义窗口属性、打包配置、随包资源映射、构建脚本、应用图标及各窗口 Tauri 能力白名单。 |

## 前端与 UI

| 文件夹与核心入口 | 职责 |
| --- | --- |
| [`web/`](../web) · [`index.html`](../web/index.html)、[`vite.config.ts`](../web/vite.config.ts)、[`tsconfig.json`](../web/tsconfig.json)、[`src/main.tsx`](../web/src/main.tsx)、[`src/App.tsx`](../web/src/App.tsx) | 前端构建入口、React 挂载点，并按 URL hash（`#/pet`、`#/bubble`、`#/settings`）分发三窗口。 |
| [`web/src/`](../web/src) · [`bindings.ts`](../web/src/bindings.ts)、[`errors.ts`](../web/src/errors.ts)、[`index.css`](../web/src/index.css)、[`theme/bubbleTheme.ts`](../web/src/theme/bubbleTheme.ts) | `tauri-specta` 生成的 Rust IPC 绑定与类型、统一错误文案格式化、Tailwind v4 全局样式以及气泡主题预设契约。 |
| [`web/src/pages/pet/`](../web/src/pages/pet) · [`PetPage.tsx`](../web/src/pages/pet/PetPage.tsx) | 装配桌宠、学习卡（`DailyStudy.tsx`）、注音渲染（`JapaneseText.tsx`），并由 `usePetState` / `usePetTurns` / `usePetRecording` / `usePetChat` / `usePetVoice` / `useLive2dBridge` 分管生命周期。 |
| [`web/src/pages/bubble/`](../web/src/pages/bubble) · [`BubblePage.tsx`](../web/src/pages/bubble/BubblePage.tsx)、[`bubbleProtocol.ts`](../web/src/pages/bubble/bubbleProtocol.ts) | 显示回复、注音、中文回显卡和查词结果，并通过共享事件协议与桌宠同步内容、设置预览和重播请求。 |
| [`web/src/pages/settings/`](../web/src/pages/settings) · [`SettingsPage.tsx`](../web/src/pages/settings/SettingsPage.tsx)、[`SettingsSidebar.tsx`](../web/src/pages/settings/SettingsSidebar.tsx)、[`ResourceCenter.tsx`](../web/src/pages/settings/ResourceCenter.tsx) | 侧栏分区设置页，管理草稿、分区保存、引擎与记忆配置、快捷键及资源中心的拖放导入/下载状态。 |
| [`web/src/avatar/`](../web/src/avatar) · [`controller.ts`](../web/src/avatar/controller.ts)、[`live2d.ts`](../web/src/avatar/live2d.ts)、[`sprite.ts`](../web/src/avatar/sprite.ts)、[`audio_player.ts`](../web/src/avatar/audio_player.ts) | 定义立绘与 Live2D 共同的挂载、表情和口型控制接口，以及前端音频播放与实时振幅分析器。 |

## 数据、构建、文档与测试夹具

| 文件夹与核心入口 | 职责 |
| --- | --- |
| [`data/`](../data) · [`README.md`](../data/README.md) | 存放随包发布的 JLPT 词表、N1–N5 句型与中文释义、汉字词干索引及词义缓存种子（共 11 个文件）。 |
| [`assets/`](../assets)、[`preview.png`](../preview.png) | 存放项目封面、产品预览图和图标/Logo 素材。 |
| [`Cargo.toml`](../Cargo.toml)、[`web/package.json`](../web/package.json) | 分别定义 Rust workspace 和前端构建、Tauri CLI 及依赖入口。 |
| [`scripts/`](../scripts) · [`fetch-runtime.ps1`](../scripts/fetch-runtime.ps1) | 拉取 Windows 构建和本地开发所需的原生引擎 DLL、Open JTalk 词典、Lindera IPADIC 及可选测试 VVM 到 `.dev-runtime/`。 |
| V2 现行文档 · [`README.md`](../README.md)、[`ARCHITECTURE.md`](../ARCHITECTURE.md)、[`docs/V2-ASSET-MAP.md`](../docs/V2-ASSET-MAP.md)、[`CHANGELOG.md`](../CHANGELOG.md) | V2 构建运行指南、架构与调用链地图、代码资产边界目录及变更记录；许可与合规见 [`LICENSE`](../LICENSE)、[`NOTICE`](../NOTICE)、[`THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md)、[`SECURITY.md`](../SECURITY.md)。 |
| 历史参考文档 · [`docs/`](../docs)（除 `V2-ASSET-MAP.md` 外） | V1（Electron）时期的设计规范、日语规则背景、旧版构建与验收文档，仅作历史与规则参考，不代表 V2 当前代码实现。 |
| [`crates/nihonco-core/src/`](../crates/nihonco-core/src) · [`test_support.rs`](../crates/nihonco-core/src/test_support.rs)，以及 [`crates/nihonco-audio/examples/`](../crates/nihonco-audio/examples) · [`m1_bench.rs`](../crates/nihonco-audio/examples/m1_bench.rs) | 分别提供核心单测隔离临时目录辅助，以及本地音频/语音引擎手工基准测试入口。 |
| [`crates/app-tauri/src/`](../crates/app-tauri/src) · [`test_http.rs`](../crates/app-tauri/src/test_http.rs)，以及 [`aivis_runtime/download/`](../crates/app-tauri/src/aivis_runtime/download) · [`origin_tests.rs`](../crates/app-tauri/src/aivis_runtime/download/origin_tests.rs)、[`inert-engine.7z`](../crates/app-tauri/src/aivis_runtime/download/inert-engine.7z) | 提供桌面回环 HTTP 测试夹具，以及 Aivis 模拟发布页、惰性归档校验和下载用例。 |
| [`web/tests/`](../web/tests) · [`petLifecycle.test.mjs`](../web/tests/petLifecycle.test.mjs)、[`chatGeneration.test.mjs`](../web/tests/chatGeneration.test.mjs)、[`japaneseText.test.mjs`](../web/tests/japaneseText.test.mjs) | 使用 Node 原生测试与模拟 IPC 验证桌宠生命周期、会话代数队列以及日语注音排版逻辑。 |

## 资产分发三层边界

1. **Git 入库并随安装包分发**：`data/` 下 11 份学习数据，以及由 [tauri.conf.json](../crates/app-tauri/tauri.conf.json) 打包的 4 组核心运行时 DLL（`voicevox_core.dll`、`voicevox_onnxruntime.dll`、`whisper.dll`、`ggml*.dll`）。
2. **构建期脚本拉取（gitignored）**：`.dev-runtime/` 由 [`scripts/fetch-runtime.ps1`](../scripts/fetch-runtime.ps1) 生成，除上述 4 组 DLL 外还包含开发期使用的词典与可选 `15.vvm`，**不入库**。
3. **运行时按需下载或用户自备（严禁随包分发）**：大型语音模型（`.vvm`、Whisper `ggml-*.bin`、ReazonSpeech `.onnx`、AivisSpeech 引擎与 `.aivmx`）、词典归档、Live2D 模型、`live2dcubismcore.min.js` 及用户配置 `config.json`。运行时统一落盘于 `%APPDATA%\jp.nihonco.desktop\`。开发机根目录如存在 `lib/`、`model/`（本地调试用 Cubism/Live2D）或 `.electron-data/`、`.whisper/`（旧版残留），均被 `.gitignore` 忽略，不参与构建分发。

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
