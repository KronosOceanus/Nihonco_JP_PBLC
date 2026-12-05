# Nihonco V2 架构地图

V2 桌面端使用 Windows、Tauri v2、Rust workspace 和 React/Vite。发布候选的代码基线为 `ab0690fd0579e4b36dbb9eb60150014310e9ec9d`。[旧 Electron 架构](docs/ARCHITECTURE.md)

## 组件与窗口

| 入口 | 职责 |
|---|---|
| [nihonco-core](crates/nihonco-core/src/lib.rs) | 业务规则、LLM、词典和学习、记忆、SQLite。平台无关，桌面端通过 `CoreService` 注入引擎和 store。 |
| [nihonco-audio](crates/nihonco-audio/src/lib.rs) | 原生采样与音频转换，提供 ASR、TTS 和 tokenizer 的具体引擎。 |
| [app-tauri](crates/app-tauri/src/lib.rs) | 装配 `AppState`，管理单实例写者、快捷键、窗口、引擎和资源生命周期、后台调度与备份。`tauri-specta` 导出 [IPC 绑定](web/src/bindings.ts)。 |
| [pet](web/src/pages/pet/PetPage.tsx) | 总装桌宠模型、学习卡、录音、看屏和回复。会话代数、播放、录音与 Live2D 由页面及专用 Hook 协作管理。 |
| [bubble](web/src/pages/bubble/BubblePage.tsx) | 消费 [跨窗协议](web/src/pages/bubble/bubbleProtocol.ts)，显示正文、独立注音的中文回显卡和查词结果，并将重播请求发回 pet。 |
| [settings](web/src/pages/settings/SettingsPage.tsx) | 读取和分范围保存设置，管理引擎资源、快捷键与记忆。三个窗口由 [App](web/src/App.tsx) 按 hash 路由。 |

`CoreService` 的共享状态与配置入口在 [service/mod.rs](crates/nihonco-core/src/service/mod.rs)。对话和场景在 [chat](crates/nihonco-core/src/service/chat.rs)，原生看屏请求在 [screen_peek](crates/app-tauri/src/screen_peek.rs)，模型调用在 [service/screen_peek](crates/nihonco-core/src/service/screen_peek.rs)。Core 另有 [voice](crates/nihonco-core/src/service/voice.rs)、[study](crates/nihonco-core/src/service/study.rs)、[lookup](crates/nihonco-core/src/service/lookup.rs)、[memory](crates/nihonco-core/src/service/memory.rs)、[resources](crates/nihonco-core/src/service/resources.rs) 和 [fallback](crates/nihonco-core/src/service/fallback.rs)，分别管理语音、学习、查词、记忆、资源与 V1 导入，以及可用于生产回退的 mock 引擎和内存 store。

## 两条调用链

**按键录音 → ASR → 对话 → 气泡与 TTS。** [shortcuts::emit_recording](crates/app-tauri/src/shortcuts.rs) 发出 `pet-push-to-talk`。[`usePetRecording`](web/src/pages/pet/usePetRecording.ts) 和 [MicCommandQueue](web/src/pages/pet/chatGeneration.ts) 串行 start、cancel 和 stop IPC。[`NativeMicRecorder`](crates/nihonco-audio/src/mic.rs) 用 CPAL 采样并转换为 16 kHz PCM，[`stop_mic_and_transcribe`](crates/app-tauri/src/commands/audio.rs) 调用 `CoreService::transcribe_asr`。Reazon 解码每段首尾各补零 0.9 秒。[Reazon ASR](crates/nihonco-audio/src/asr_reazon.rs)

[`usePetChat.respond`](web/src/pages/pet/usePetChat.ts) 经 [`run_chat_turn`](crates/app-tauri/src/commands/chat.rs) 将代数与入场权限传给 `CoreService::run_admitted_chat_turn`。正文 `replyJp` / `ruby` 与回显 `echoJp` / `echoRuby` 分别随 `bubble-content` 发送。自动播放和重播沿用该轮 `effectiveMode`，[`usePetVoice`](web/src/pages/pet/usePetVoice.ts) 仅将主回复 `speechText` 和正文读音送入 `resolve_tts_request` / `synthesize_tts`，播放振幅由 [`useLive2dBridge`](web/src/pages/pet/useLive2dBridge.ts) 接至模型口型。清会话按 `memory_write` → `history` 加锁，代数推进让旧轮次失效，[`usePetTurns`](web/src/pages/pet/usePetTurns.ts) 同步取消和清理页面状态。

**配置写入 → 引擎切换与记忆调度。** Settings 的 `updateConfig` 进入 [commands::app::update_config](crates/app-tauri/src/commands/app.rs) 和 [`AppState::write_config`](crates/app-tauri/src/runtime/mod.rs)。在 `config_write` 内合并范围、校验、准备候选引擎，再保存配置并调用 `CoreService::update_config`。之后换入 TTS／ASR、按需清 TTS 缓存并协调 [Aivis](crates/app-tauri/src/aivis_runtime/mod.rs)。自动记忆授权变更在 Core 内更新权限并唤醒 [`MemoryScheduler`](crates/app-tauri/src/memory_scheduler.rs)。调度器在模型调用前取得快照，返回后按代数和权限复核，再通过短数据库写入阶段保存摘要或记忆。[备份](crates/app-tauri/src/runtime/backup.rs) 依次独占 `database_writes` 和 `config_write`，完成 SQLite checkpoint 后复制配置与数据库。

文件超过 600 行时，把新增独立子功能放进子模块或 Hook。

## 发布候选

`git log --oneline v2..HEAD` 在代码基线上的顺序如下，地图另有一笔文档提交。

- `ab0690f` B4 按职责拆分 `CoreService`。
- `ed8c805` B3 拆分桌宠页面的语音、录音、对话和 Live2D 生命周期。
- `066c390` B2 拆分桌面 `AppState` 的运行时职责。
- `d3b091d` B1 拆分 Aivis 进程、下载与模型管理。
- `ef62a14` 02 清理旧 ASR 热词、IPC 和桌宠贴边残余。
- `fa6bcb9` Light 模式按文本字段处理冲突读音。
- `6e19fbb` 强化 Reazon 前缀恢复对短脉冲和风扇噪声的处理。
- `fcd47f9` 中文输入的日语回显卡使用独立注音。
- `6bc216d` 恢复 Reazon 低音量前缀并拒绝持续噪声。

02 冻结绑定 SHA-256 为 `620FB70391A3EAE2CA9818DAA51893C67582EDFB5BF95C68ABBE37F2FAABBA6F`，B3 与 B4 逐字节复核一致。B1 隔离实启和 B2 已独立审查。B3 独立复验了 WebView2 注音、查词和缓存重播。B3、B4 门禁各为 Rust 386 通过、10 忽略、0 失败，Web 16 通过、0 跳过、0 失败。

第 6 次先独立审查 B4，再验收发布候选。待真机项包括物理按键录音及竞态、实际托管 HTTP TTS 冷启动、真实外部供应商和主观声学及口型，随后按发布单完成 7 秒实启冒烟。
