# Nihonco V2 架构地图

V2 桌面端使用 Windows、Tauri v2、Rust workspace 和 React/Vite。当前结构基于 `v2` 的 M5.7 基线（标签 `v2-m5.7-done` `2eba9a2` 及后续本地维护）。模块清单与边界见 [代码资产目录](docs/V2-ASSET-MAP.md)，旧版 Electron 架构见 [历史架构文档](docs/ARCHITECTURE.md)。

## 组件与窗口

| 入口 | 职责 |
|---|---|
| [nihonco-core](crates/nihonco-core/src/lib.rs) | 业务规则、LLM、词典和学习、记忆、SQLite。平台无关，桌面端通过 `CoreService` 注入引擎和 store。 |
| [nihonco-audio](crates/nihonco-audio/src/lib.rs) | 原生采样与音频转换，提供 ASR、TTS 和 tokenizer 的具体引擎。 |
| [app-tauri](crates/app-tauri/src/lib.rs) | 装配 `AppState`，管理单实例写者、快捷键、窗口、引擎和资源生命周期、后台调度与备份。`tauri-specta` 导出 [IPC 绑定](web/src/bindings.ts)。 |
| [pet](web/src/pages/pet/PetPage.tsx) | 总装桌宠模型、学习卡、录音、看屏和回复。会话代数、播放、录音与 Live2D 由页面及专用 Hook 协作管理，Live2D 启动期间避免误闪回立绘 fallback。 |
| [bubble](web/src/pages/bubble/BubblePage.tsx) | 消费 [跨窗协议](web/src/pages/bubble/bubbleProtocol.ts)，显示正文、独立注音的中文回显卡和查词结果，并将重播请求发回 pet。 |
| [settings](web/src/pages/settings/SettingsPage.tsx) | 读取和分范围保存设置，管理引擎资源、快捷键与记忆。三个窗口由 [App](web/src/App.tsx) 按 hash 路由。 |

`CoreService` 的共享状态与配置入口在 [service/mod.rs](crates/nihonco-core/src/service/mod.rs)。对话和场景在 [chat](crates/nihonco-core/src/service/chat.rs)，原生看屏请求在 [screen_peek](crates/app-tauri/src/screen_peek.rs)，模型调用在 [service/screen_peek](crates/nihonco-core/src/service/screen_peek.rs)。Core 另有 [voice](crates/nihonco-core/src/service/voice.rs)、[study](crates/nihonco-core/src/service/study.rs)、[lookup](crates/nihonco-core/src/service/lookup.rs)、[memory](crates/nihonco-core/src/service/memory.rs)、[resources](crates/nihonco-core/src/service/resources.rs) 和 [fallback](crates/nihonco-core/src/service/fallback.rs)，分别管理语音、学习、查词、记忆、资源与原子化 V1 导入，以及可用于回退的 mock 引擎和内存 store。

## 两条核心调用链

**按键录音 → ASR → 对话 → 气泡与 TTS。** [shortcuts::emit_recording](crates/app-tauri/src/shortcuts.rs) 发出 `pet-push-to-talk`。[`usePetRecording`](web/src/pages/pet/usePetRecording.ts) 和 [MicCommandQueue](web/src/pages/pet/chatGeneration.ts) 串行 start、cancel 和 stop IPC。[`NativeMicRecorder`](crates/nihonco-audio/src/mic.rs) 用 CPAL 采样并转换为 16 kHz PCM，[`stop_mic_and_transcribe`](crates/app-tauri/src/commands/audio.rs) 将录音片段绑定到开始时的 ASR 路由并调用 `CoreService::transcribe_asr`。Reazon 解码每段首尾各补零 0.9 秒并做低音量前缀恢复与持续噪声拒绝（[Reazon ASR](crates/nihonco-audio/src/asr_reazon.rs)）。

[`usePetChat.respond`](web/src/pages/pet/usePetChat.ts) 经 [`run_chat_turn`](crates/app-tauri/src/commands/chat.rs) 将代数与入场权限传给 `CoreService::run_admitted_chat_turn`。正文 `replyJp` / `ruby` 与回显 `echoJp` / `echoRuby` 分别随 `bubble-content` 发送。自动播放和重播沿用该轮 `effectiveMode`，[`usePetVoice`](web/src/pages/pet/usePetVoice.ts) 仅将主回复 `speechText` 和正文读音送入 `resolve_tts_request` / `synthesize_tts`，播放振幅由 [`useLive2dBridge`](web/src/pages/pet/useLive2dBridge.ts) 接至模型口型。清会话按 `memory_write` → `history` 加锁，代数推进让旧轮次失效，[`usePetTurns`](web/src/pages/pet/usePetTurns.ts) 同步取消和清理页面状态。

**配置写入 → 引擎切换与记忆调度。** Settings 的 `updateConfig` 进入 [commands::app::update_config](crates/app-tauri/src/commands/app.rs) 和 [`AppState::write_config`](crates/app-tauri/src/runtime/mod.rs)。在 `config_write` 内合并范围、校验、绑定供应商来源凭据、准备候选引擎，再保存配置并调用 `CoreService::update_config`。之后换入 TTS／ASR、按需清 TTS 缓存并协调 [Aivis 运行时](crates/app-tauri/src/aivis_runtime/mod.rs)（支持官方/镜像/兼容下载与本地目录兼容模式）。自动记忆授权变更在 Core 内更新权限并唤醒 [`MemoryScheduler`](crates/app-tauri/src/memory_scheduler.rs)。调度器在模型调用前取得快照，返回后按接收者、代数和权限复核，再通过短数据库写入阶段保存摘要或记忆。[备份](crates/app-tauri/src/runtime/backup.rs) 依次独占 `database_writes` 和 `config_write`，完成 SQLite checkpoint 后复制配置与数据库。

## 结构约定与演进记录

- 文件超过 600 行时，优先将新增独立子功能拆入子模块或独立 Hook。
- **M5.5（`v2-m5.5-done`）**：SQLite v3 会话摘要与跨重启续接、可选自动记忆提取与单写者隔离。
- **M5.6（`v2-m5.6-done`）**：清理退役热词/IPC/贴边残余，并按领域拆分 `aivis_runtime`、`runtime`、`PetPage` 与 `CoreService`。
- **M5.7（`v2-m5.7-done`）**：来源凭据与异步边界加固、原子 V1 导入、Cubism Core 显式安装、Aivis 官方/镜像/兼容下载与归档校验、公共音频/假名/日志收敛。
