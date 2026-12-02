# Nihonco V2 架构设计与多协作者实施蓝图

> **状态**：已拍板实施（`v2` 分支，V1 基线标签 `v1-baseline` = `452f88d`）  
> **目标**：彻底重构 V1（Electron + 多进程 HTTP 套娃 + 散装 2GB TTS + 350MB `kuromoji` + 无类型全局脚本），打造**单进程、轻体积、低内存、开箱即用**的现代架构；先聚焦 **Windows**，通过清晰分层为后续移植 **Android** 预留零重写路径。

---

## 1. 架构目标与核心指标

| 维度 | V1 现状（Electron 散装） | V2 目标（Tauri v2 + Rust 一体核） |
|---|---|---|
| **安装包本体** | ~120 MB（不含引擎的空壳） | **~25–38 MB**（含 TTS/ASR/外置分词词典 + 默认立绘；词典若按需下载可压至 ~20–25 MB） |
| **含模型总磁盘** | ~2.5 GB（含完整 VOICEVOX） | **~280–350 MB**（`15.vvm` 64MB + `ggml-small` 181MB + 词典） |
| **运行常驻内存** | ~2.2–2.8 GB | **~350–650 MB**（空闲卸载模型可压至 <150 MB） |
| **进程 / 本地端口** | 4–5 个进程，3–4 个本地 HTTP 端口 | **1 个主进程 + WebView2，0 个本地端口** |
| **前端技术栈** | 无构建全局脚本 + 75 个无类型 IPC | **Vite + React + TypeScript + Tailwind + `tauri-specta`** |
| **TTS** | 托管 2GB VOICEVOX / AivisSpeech | **内置 `voicevox_core` 0.16**（按需下 `.vvm`）+ 可选外部 HTTP URL |
| **ASR** | `whisper-server.exe` + Node HTTP 代理 | **进程内 `whisper.cpp` 动态后端**（默认 Vulkan + CPU，可选热挂 CUDA） |
| **分词 / 振假名** | `kuromoji`（常驻 ~350 MB RAM） | **Rust `lindera`（IPADIC）**（内存数十 MB，兼容 Android） |
| **本地存储** | 十几个散落 JSON + 手工备份轮转 | **SQLite 单库**（学习/记忆/历史）+ **`config.json`**（纯文本配置） |

---

## 2. 总体架构与分层设计

```mermaid
flowchart TB
  subgraph Web["前端 SPA（Vite + React + TypeScript）"]
    Pet["路由 /pet（透明穿透桌宠窗）"]
    Settings["路由 /settings（独立设置 / 资源中心窗）"]
    Avatar["纯 TS 形象引擎（默认差分立绘 / 可选 PixiJS Live2D + WebAudio 口型）"]
    Bindings["bindings.ts（tauri-specta 自动生成强类型契约）"]
    Pet --> Avatar
    Pet --> Bindings
    Settings --> Bindings
  end

  subgraph Shell["crates/app-tauri（平台壳层）"]
    Win["双窗口管理 / 透明穿透 / 托盘 / 全局快捷键"]
    Cmd["Tauri Commands & Events（强类型暴露）"]
    AssetProto["Tauri Asset 协议（零本地 HTTP 静态服）"]
  end

  subgraph Core["crates/nihonco-core（100% 跨平台纯 Rust，可直迁 Android）"]
    LLM["LLM 客户端 / Prompt / 回合解析"]
    Study["単語 & 例文 SRS / 三池状态机 / 判分 / 中日语守卫"]
    Memory["人格与轻量记忆提取"]
    SpeechText["朗读规范化规则（继承 V1 规则）"]
    Store["SQLite（nihonco.db）+ config.json + V1 导入器"]
    Downloader["统一资源下载器（镜像优先 / 断点续传 / SHA-256）"]
    Traits["核心 Trait 契约：TtsEngine / AsrEngine / Tokenizer"]
  end

  subgraph Audio["crates/nihonco-audio（本地原生推理引擎）"]
    VV["voicevox_core 0.16 + 外部兼容 HTTP 回退"]
    Whisper["whisper.cpp 动态后端（Vulkan / CPU / 可选 CUDA 插件）"]
    Lindera["lindera（IPADIC 分词 / 读音 / 词形还原）"]
    Wav["WAV 峰值归一化 / 首尾淡入淡出"]
  end

  Bindings <--> Cmd
  Cmd --> Core
  Cmd --> Audio
  Audio -.实现.-> Traits
```

### 为未来移植 Android 预埋的 3 条防线
1. **`nihonco-core` 零桌面依赖**：不引入任何 Windows API、窗口句柄或托盘类型，100% 直接编进 Android。
2. **推理层全部走 Trait**：`voicevox_core` 与 `whisper.cpp` 均官方支持 Android NDK；未来手机端若需省电切换系统/云端 TTS/ASR，只需新增 Trait 实现。
3. **单 SPA 路由兼容双形态**：Windows 下用两个 Tauri 窗口分别打开 `#/pet` 和 `#/settings`；Android 下单窗口直接在这两个路由间切换，前端页面代码零重写。

---

## 3. `v2` 分支仓库目录规范

从 `452f88d`（`origin/main`，本地无 `main` 分支）切出 `v2` 分支，并打 `v1-baseline` 标签指向 `452f88d`。**保留静态资产（`data/`、`assets/`、`docs/`），清理 V1 的 Electron/Node/Python 代码**；对照旧规则时统一用 `git show 452f88d:<path>`（或 `git show v1-baseline:<path>`）查阅。

```text
nihonco/ (branch: v2)
├── Cargo.toml                     # Cargo Workspace 根配置
├── crates/
│   ├── nihonco-core/              # [Track A 负责] 纯业务领域与持久化
│   │   └── src/
│   │       ├── traits.rs          # TtsEngine / AsrEngine / Tokenizer / StudyStore
│   │       ├── dto.rs             # 前后端共享 DTO（可选 specta feature，零 Tauri 依赖）
│   │       ├── service.rs         # CoreService 高层门面签名（M0 锁定）
│   │       ├── config.rs          # config.json 读写与校验
│   │       ├── storage/           # SQLite schema、迁移、CRUD、V1 JSON 导入
│   │       ├── data/              # 加载 data/jlpt.json、patterns-n1..n5.json 等
│   │       ├── study/             # wordbook、vocab_daily、pattern_daily、drill、srs
│   │       ├── jp/                # speech_text、reading、example_check、lang_guard、lookup
│   │       ├── llm/               # OpenAI 兼容客户端、prompt、turn、memory_extract
│   │       └── assets/            # manifest 清单、镜像优先下载器、SHA-256、断点续传
│   │
│   ├── nihonco-audio/             # [Track B 负责] 原生音频与推理引擎
│   │   └── src/
│   │       ├── tts_voicevox.rs    # voicevox_core 0.16（按需 load/unload .vvm）
│   │       ├── tts_http.rs        # 可选外部 VOICEVOX/AivisSpeech HTTP 兼容客户端
│   │       ├── asr_whisper.rs     # whisper.cpp 动态后端 FFI（Vulkan/CPU/CUDA）
│   │       ├── tokenizer.rs       # lindera IPADIC 分词、读音、原型还原
│   │       └── wav.rs             # PCM16 峰值归一化、10ms 淡入淡出、16k 重采样
│   │
│   └── app-tauri/                 # [Track C 负责] Tauri v2 桌面壳与命令层
│       ├── tauri.conf.json
│       ├── capabilities/
│       └── src/
│           ├── main.rs / lib.rs   # 启动装配、状态容器、依赖注入
│           ├── window.rs          # 双窗生命周期、透明穿透、置顶、尺寸记忆
│           ├── tray.rs            # 系统托盘与全局快捷键
│           └── commands/          # 按领域拆分的 #[tauri::command] + specta 导出
│
├── web/                           # [Track C 负责] Vite + React + TS + Tailwind
│   ├── package.json
│   └── src/
│       ├── bindings.ts            # 自动生成（禁止手改）
│       ├── avatar/                # 纯 TS 形象引擎（与 React 渲染树完全隔离）
│       │   ├── controller.ts      # 统一接口：setMouth(rms)、setExpression、playMotion
│       │   ├── sprite.ts          # 内置免版权差分立绘（开箱即用兜底）
│       │   ├── live2d.ts          # PixiJS + Live2D 渲染器（可选导入启用）
│       │   └── audio_player.ts    # WebAudio 播放队列、打断、实时口型包络
│       ├── recorder/              # 麦克风采集、16k PCM/WAV 编码、VAD/时长校验
│       ├── stores/                # Zustand 轻量状态（模式、对话流、学习进度）
│       ├── pages/pet/             # 桌宠界面（气泡、黄卡、単語/例文卡、回显、点词弹窗）
│       └── pages/settings/        # 设置窗（首次引导、模型下载中心、LLM/TTS/ASR/Live2D/记忆/词本）
│
├── scripts/
│   └── fetch-runtime.ps1          # [Track B 负责] 拉取开发期原生 DLL/词典至 .dev-runtime/
├── data/                          # 直接继承 V1 静态词库与句型 JSON（只读共享）
├── assets/                        # 图标与默认免版权立绘素材
└── docs/                          # 保留 V1 规则文档作为领域参考，新增 V2 设计文档
```

---

## 4. 关键技术决策与红线约定

### 4.1 砍掉的 V1 历史包袱
- ❌ Python `asr.py` / MLX 路径
- ❌ 实验性 Genie TTS 路径
- ❌ 重型 VOICEVOX / AivisSpeech 进程托管与引擎 zip 拖拽安装（保留高级设置项「外部 VOICEVOX 兼容 HTTP URL」，供手动开启 AivisSpeech 或完整版 VOICEVOX 的用户连接）
- ❌ `kuromoji`、本地静态 HTTP 服务器、Whisper 子进程 + 8765/8766 双端口代理

### 4.2 ASR 动态后端策略（速度与体积兼得）
- **不采用 `whisper-rs` 默认 MSVC 静态编译**（规避静态链接下 Vulkan 后端注册失效及无法热插拔 CUDA 的问题）。
- **采用 `whisper.cpp` 官方动态库 + 轻薄 Rust FFI**：
  - 安装包默认内置 `whisper.dll` + `ggml.dll` + `ggml-vulkan.dll` + `ggml-cpu.dll`（仅数 MB），N/A/I 全系显卡开箱即享 GPU 加速。
  - 初始化显式优先独立显卡，并上报实际命中的设备名（严禁静默回落 CPU 而不告知用户）。
  - 支持应用内可选安装 **CUDA 加速插件包**（`ggml-cuda.dll` + 运行库），同核心热切换，无需另起 HTTP 服务。
  - **M1 强制实测**：在本机同一段日语音频 + `ggml-small-q5_1.bin` 上实测对比 Vulkan 与 CUDA 毫秒耗时。

### 4.3 资源下载器、词典加载与合规边界
- **内置打包（MIT/BSD，用户零下载）**：`voicevox_core`、`onnxruntime`（CPU）、`open_jtalk_dic`、`whisper.dll` + `ggml-vulkan/cpu`、默认免版权立绘。
- **`lindera` 分词词典红线**：严禁启用 `embedded-ipadic` 将词典静态编进 `.exe`（会暴涨 35–50 MB），改为外置词典目录加载（随安装包压缩约 +10–15 MB，或纳入首次初始化下载）。
- **开发期二进制禁入 Git**：所有原生 DLL/词典/测试模型统一放在 `.dev-runtime/`（加入 `.gitignore`），通过 `scripts/fetch-runtime.ps1` 自动拉取。
- **应用内一键按需下载（镜像优先 → 官方回退 + Range 断点续传 + 强制 SHA-256）**：
  - **Whisper 模型**（如 `ggml-small-q5_1.bin`，181 MB）：`hf-mirror.com` 优先 → `huggingface.co` 官方回退（MIT，安全可镜像）。
  - **VOICEVOX 声线**（如 `15.vvm` 小夜，64 MB）：UI 展示角色使用条款，用户确认后从 `github.com/VOICEVOX/voicevox_vvm` 官方源（自动继承系统代理 / 可配加速前缀）拉取；**不私自二次托管受限 `.vvm`**。
  - **所有资源均提供“本地文件导入”兜底入口**。
- **Live2D**：因 Cubism Core 为专有 SDK，保持引导去 Live2D 官网下载后本地导入；未导入时使用内置默认差分立绘正常完整运行。

### 4.4 本地存储设计
- **`config.json`**（纯文本，方便人眼查看与排查）：LLM 配置（API Key、Base URL、Model）、TTS 声线/语速参数、ASR 模型与后端偏好、窗口位置/尺寸、快捷键、代理/镜像模式。
- **`nihonco.db`**（SQLite + WAL 模式，单文件）：
  - `word_progress`（单词 SRS 状态：stage / streak / due_at / interval_days / alts）
  - `daily_batches`（当日単語/例文批次与统计）
  - `pattern_progress`（句型复习与造句记录）
  - `memory_profile` / `memory_episodes`（人格偏好与长期记忆）
  - `enrich_cache`（词条释义/例句缓存）
  - `conv_logs` / `asr_logs`（可选日志与回溯）
- 提供 **V1 数据导入器**：一键读取旧版 `%APPDATA%\Nihonco\data\wordbook.json`、`patternbook.json`、`persona.json` 写入 SQLite。

---

## 5. 多人 / 多 Agent 并行协作分工（3 条解耦轨道）

为避免 2–3 个协作者互相改同一批文件产生合并冲突，采用 **“M0 锁契约 → 三轨并行 → 里程碑合流”** 模式：

| 轨道 | 负责目录 | 核心产出 | 独立自测方式 |
|---|---|---|---|
| **Track A：核心与数据** | `crates/nihonco-core/` | Trait/DTO 契约、SQLite + `config.json` + V1 导入、JLPT/句型加载、SRS 状态机、日语判分/朗读规范化、LLM/记忆、资源下载器 | `cargo test -p nihonco-core`（使用 Mock TTS/ASR/Tokenizer，覆齐核心业务语义测试） |
| **Track B：本地 AI 音频** | `crates/nihonco-audio/`<br>`scripts/fetch-runtime.ps1` | `voicevox_core` 0.16 封装 + 外部 HTTP TTS、`whisper.cpp` 动态后端 FFI（Vulkan/CPU/CUDA）、`lindera` 外置词典分词/振假名/原型、WAV 处理、运行时拉取脚本 | `cargo test -p nihonco-audio` + 独立 CLI 基准脚本（实测合成/识别耗时、设备名与内存） |
| **Track C：桌面壳与前端** | `crates/app-tauri/`<br>`web/` | Tauri v2 双窗/透明穿透/托盘/快捷键、`tauri-specta` 契约导出、M1 真实引擎接线、React+TS UI、纯 TS 形象引擎（默认立绘 + Live2D + 口型）、麦克风录音 | `cargo check -p app-tauri` + `npm run typecheck` + 端到端界面与透明穿透实测 |

> [!IMPORTANT]
> **防冲突协作铁律（契约优先）**
> 1. **M0 阶段必须先合并 `traits.rs` 和初始 `commands/` 签名**，三轨基于同一份 Trait 和 `bindings.ts` 各自推进。
> 2. **跨轨禁止越界改文件**：Track A 不碰 `web/` 和 `nihonco-audio/`；Track B 只实现 `nihonco-core::traits` 定义的接口；Track C 仅通过 `app-tauri/src/commands/` 胶水层调用 A 和 B，不把业务逻辑写进前端或 `commands/`。
> 3. 若采用 **2 人/2 Agent 协作**：建议 **协作者 1 合并 Track A + Track B（纯 Rust 后端与 AI 引擎）**，**协作者 2 负责 Track C（Tauri 壳层 + React/TS + Live2D/音频前端）**，接口界面恰好就是 `tauri-specta` 自动生成的 `bindings.ts`，边界极其清晰！

---

## 6. 核心接口契约草案（M0 锁定）

```rust
// crates/nihonco-core/src/traits.rs（摘要）

pub trait TtsEngine: Send + Sync {
    fn engine_id(&self) -> &str;
    fn list_speakers(&self) -> Result<Vec<SpeakerInfo>>;
    fn synthesize(&self, req: &TtsRequest) -> Result<Vec<u8>>; // 返回 WAV 字节
    fn unload_idle(&self) -> Result<()>;                       // 空闲卸载 VVM 省内存
}

pub trait AsrEngine: Send + Sync {
    fn active_backend(&self) -> AsrBackendInfo; // 例如 Vulkan(RTX 4060) / CUDA / CPU
    fn transcribe(&self, pcm_16k: &[f32], opts: &AsrOptions) -> Result<AsrResult>;
}

pub trait Tokenizer: Send + Sync {
    fn tokenize(&self, text: &str) -> Result<Vec<Token>>;      // surface, base_form, reading_kana, pos
    fn furigana(&self, text: &str) -> Result<Vec<RubySpan>>;   // 原文与读音逐段对齐
}
```

---

## 7. 分阶段实施里程碑（Vertical Slice）

### M0：脚手架与契约锁定（预计 0.5 天，单人一次性跑通防半路交接）
- [x] 在 `C:\nihonco` 安装本机缺失工具链（Rust `rustup` + MSVC C++ Build Tools；动态库模式无需安装 Vulkan SDK），确认 Node 与 WebView2 就绪。
- [x] 从 `452f88d`（`origin/main`）切出 `v2` 分支并打 `v1-baseline` 标签，建立干净的 Workspace 结构与 `.gitignore`（排除 `.dev-runtime/`），保留 `data/` 与 `assets/`。
- [x] 一次性锁定 `traits.rs` + `dto.rs` + `CoreService` 门面桩与 Mock 实现，跑通极简 `app-tauri` + `web` 初始化与首次 `web/src/bindings.ts` 导出，确保 `cargo check` 与 `npm run typecheck` 双绿，打 `v2-m0-locked` 标签后切出三条并行分支。

### M1：高风险核心 PoC 联调（三轨并行 → Track C 真机接线 → 人类验收）
- [x] **Track B**：交付可独立验证的 ASR/TTS/分词真实引擎与 `scripts/fetch-runtime.ps1`：`voicevox_core` 0.16 加载 `15.vvm` 合成小夜 WAV（空闲卸载回收 311 MiB）；`whisper.cpp` 动态后端在本机 RTX 4060 实测 **Vulkan 99–111 ms vs CUDA 116–119 ms vs CPU ~5000 ms**；`lindera` 外置词典（mmap 仅 +1.6 MiB）跑通振假名与原型还原；提前完成外部 VOICEVOX/AivisSpeech HTTP 客户端与静音防幻听。
- [x] **Track C（前半段 Mock → 后半段真机接线）**：跑通 Tauri v2 透明无边框双窗 + 像素级鼠标穿透 + 默认立绘 & Live2D（Hiyori）口型 + 真实 ASR/TTS/SQLite/Config 接线与 `spawn_blocking`。
- [x] **Track A**：`config.json` + SQLite WAL 建表迁移框架 + 断点续传 SHA-256 资源下载器全部跑通单测（53 项全绿）。
- **M1 验收红线**：点击透明桌宠可录音 → 本机 GPU <0.8s 出日语字 → `voicevox_core` <0.8s 读出小夜声音 → 角色嘴巴同步张合；空闲/运行内存与安装包体积初步达标。

### M1.5：桌宠原生质感与语音体验精修（人类 M1 试玩反馈闭环）
- [x] **底层契约与预加载接口（主干锁定）**：`TtsConfig` 新增 `preload_on_startup` / `startup_greeting`；`AppConfig` 新增 `MicConfig`（`mode: alwaysOn | timed | onDemand`、`release_after_secs`、`auto_downgrade_bluetooth`）；`AvatarConfig` 新增 `offset_y`；`TtsEngine` 新增 `preload(speaker_id)` 并由 `VoicevoxCoreEngine` 实现静默预加载，导出新 `web/src/bindings.ts`。
- [x] **原生桌宠质感（Track C）**：Live2D 全局鼠标视线跟随（`ParamAngleX/Y` + `ParamEyeBallX/Y` + `ParamBodyAngleX`）；区分左键点击（`TapBody`）与 Rust 原生丝滑拖拽；右键轻点原生菜单（设置 / 置顶 / 重置立绘位置 / 退出）与右键上下拖动自由构图半身；滚轮锚点等比缩放；气泡跟随 Hiyori 头部锚定；`tray.rs` 系统托盘图标与干净退出。
- [x] **启动预热与开场问候（Track C）**：桌宠弹出后后台异步调用 `preload_tts` 静默预加载默认 `.vvm`（不阻塞启动、闲置仍自动卸载）；可选「启动开场白」按时段说一句短日语顺带热身 ONNX 图，播报前置 80ms 静音防吃开头。
- [x] **原生 WASAPI 麦克风三档保活（Track B + Track C）**：彻底替换 WebView2 `getUserMedia`（根治 Windows 通信 80% 降音与 Realtek/Intel 智音通话音质降级），改由 `nihonco-audio::mic::NativeMicRecorder` 走原生 WASAPI `eConsole` 通道，落地常开麦 / 延时 N 秒释放（每次录音重置）/ 仅录音开麦 + 蓝牙 HFP 自动降级与热插拔检测 + 设置页利弊说明与实时设备状态。

### M2：语音对话闭环与资源中心
- [x] **Track A**：LLM 客户端、会話/解説 Prompt、回合解析去重、朗读规范化、中日语误识别守卫、10 份静态词库/句型索引、点词查询引擎、短时 10 轮历史与记忆注入、`conv` 脱敏日志与精确 ASR 日志前缀分流、内置资源清单接线（113 项单测全绿）。
- [x] **Track B**：M2 音频核心（外部 HTTP TTS、WAV 归一化/淡入淡出、热词 prompt 透传、静音防幻听、静默预加载、原生 WASAPI 麦克风）已提前交付（12 项单测全绿）。
- [x] **Track C**：Live2D GPU 降耗（光标未动跳过 `gl.readPixels` + 60/30 FPS 智能限帧 + 用户可配帧率菜单，核显待机 56.1% → 4.89%）+ 完整桌宠对话 UI（气泡、黄卡纠错、中译日回显、振假名、点词查词弹窗、长句按标点分句流式播报队列）+ 独立设置窗（首次引导、一键下载/断点续传/导入 Whisper 模型与 `.vvm` 声线并热重载、LLM 配置与连通测试、外部 HTTP TTS 热切换、Live2D 导入）。

### M3：学习系统迁入、V1 迁移与发布打包
- [x] **Track A**：完整迁入 単語（每日 20 词 + SRS + 三池状态机 + 也算对）与 例文（每日 5 句型 + 规则/LLM 判分）+ 长期记忆提取 + V1 JSON 导入器 + 点词在线 LLM 补例句（写入 SQLite `enrich_cache`）+ 场景人设预设（`scenes`），全量 `nihonco-core` 154 项纯 Rust 业务语义测试 100% 跑绿、Clippy 零警告。
- [x] **Track C**：単語/例文卡片 UI、词本/记忆管理页、**场景预设切换**、**点词一键补例句入口**、**设置页运维小工具（一键打开数据目录 / 清理缓存 / 导出备份）**、**Live2D ZIP / 文件夹一键导入与多模型切换（告别手输路径，防 Zip Slip）**、全局快捷键（热重绑与冲突回滚）、全页原生文件选择框、系统托盘、日志查看，完成桌面壳与交互验证（16 项单测全绿）。
- [x] **集成与发布**：Track A/B/C 全仓 182 项测试 100% 跑绿（`nihonco-core` 154 + `nihonco-audio` 12 + `app-tauri` 16）；NSIS 安装包 `Nihonco_2.0.0-alpha.0_x64-setup.exe` 实测 **38.11 MiB**（37 份白名单开源资源、0 受限模型/专有文件）；冷启动 **3.227 秒**；待机主进程内存 **147.81 MiB**（含 WebView2 合计 664.51 MiB）；本地打标 `v2-m3-done` / `v2.0.0-rc.1`。

### M4：多声线情绪路由、云端 AI 语音与屏幕陪伴（一起看日语）
- [x] **契约锁定 + Track B**：锁定 `TtsProviderMode::CloudAi`、`VoiceRouteRule`、`TtsResolveRequest`、`ScreenPeekConfig` / `ScreenPeekRequest` / `ScreenPeekResponse`；实现 `nihonco-audio::tts_cloud::CloudAiTtsEngine`（OpenAI 兼容 `/audio/speech` WAV 合成、情绪指令透传、错误脱敏与 WAV 归一化）及 `VoicevoxCoreEngine` 跨 `.vvm` 切换自动卸载旧模型保内存。
- [x] **Track A**：在 `assets/manifest.rs` 补齐 5 套精选 `.vvm` 声线包（`15.vvm` 小夜+青山龍星、`0.vvm` ずんだもん、`11.vvm` ナースロボ＿タイプＴ、`18.vvm` 中部つるぎ、`24.vvm` 暁記ミタマ）官方直链、精确字节数、真实 SHA-256 与角色条款；实现纯 Rust `voice_director`（`resolve_tts_request`：默认声线、情绪自动切多风格、场景/模式规则路由、语速/音高/抑扬微调与云端情绪指令生成）；实现多模态看屏引擎 `run_screen_peek`（OpenAI 兼容视觉请求、朋友吐槽 / 正经老师双风格 Prompt、1–2 个画面词卡提取、短期历史摘要注入与脱敏 `peek` 日志），171 项纯 Rust 测试全绿、Clippy 零警告。
- [x] **Track C**：Windows 原生 Win32 内存截屏与像素采集前后双重窗口标题隐私黑名单守卫（自动跳过桌宠自身与锁屏/安全桌面，默认截当前激活窗口可切主屏且扫描主屏相交外部窗口，纯内存缩放 ≤1024px JPEG 不落盘，64-bit 指纹静止去重）；桌宠「👁 看屏」按钮、画面关键词卡（点词朗读/查词）与默认关闭的定时看屏；设置页三轨 TTS 自由切换（多 VVM 热重载 + 角色/风格 + 语速/音高/抑扬滑块 + 路由规则 / 云端 AI 语音配置与试听 / 外部 HTTP TTS）+ 屏幕陪伴设置面板（21 项离线单测 + 2 项真机用例通过）。
- [x] **M4 集成与发布**：全仓 207 项测试 100% 跑绿（`nihonco-core` 171 + `nihonco-audio` 15 + `app-tauri` 21），`--no-default-features`、Clippy 与前端构建全部 0 错 0 警告；新版 NSIS 安装包 `Nihonco_2.0.0-alpha.0_x64-setup.exe` 实测 **38.27 MiB**（40,130,858 字节，SHA-256 `1F50B517D1D64637BD50E67184B807268DDA75A71BF6D50CB7A35515546C34E7`），零新增重型依赖、白名单资源零越界；本地打标 `v2-m4-done` / `v2.0.0-rc.2`。

### M4.5：思考模型修复、可用模型检测与全面交互精修（人类 M4 试玩反馈闭环）
- [x] **核心层与契约锁定（`v2-m4.5-locked`）**：修复思考模型（如 `deepseek-v4.1-flash-1017`）在 `test_connection` 下因 `max_tokens: 1` 及 `reasoning_content` 误报 `缺少 choices[0].message.content` 的问题；新增 `ReasoningEffort`（默认 `auto` 省略字段保兼容、HTTP 400 中文提示、思考档提升 `max_tokens`）；新增 OpenAI 兼容 `/models` 模型检测与自适应 `/v1` 补齐（`list_provider_models`，按 `Chat / Vision / Tts` 智能优先排序）；新增 `CompanionMode`（默认混合 / 纯聊天 / 纯学习）提示词与纠错黄卡联动；暴露内置声线人设目录 `list_voice_personas()` 及 `petUi` / `hoverPushToTalk` 持久化配置校验（`nihonco-core` 176 项纯 Rust 测试全绿）。
- [x] **桌面壳与全部设置页（Part A）**：主对话 LLM / 云端 AI TTS / 视觉窥屏三处接入「检测可用模型」+ 自动补齐 `/v1` 回填 + 推荐排序下拉与可手填输入 + 思考强度选择；语音设置升级为「角色人设 + 仅当前角色风格 + 缺包一键下载并同步资源中心进度」二级联动；全页补充英文术语通俗中文简介（ASR/TTS/LLM/WASAPI/Live2D/Cubism Core），资源中心保留 5 套 `.vvm` 角色简介并将 Lindera/CUDA 收纳进默认折叠维护区；麦克风保活改为默认折叠摘要；新增桌宠右键菜单「陪伴模式三档 / 收起展开底部菜单 / 重置对话框位置与大小」；实现基于非透明像素命中状态机的「悬停桌宠按住说话」动态快捷键（含离窗保录与切换防抢占保护，`app-tauri` 26 项单测全绿）。
- [x] **桌宠舞台交互精修（Part B）**：移除 `Mock` 等引擎名药丸，按需中文引导资源中心；识别耗时迁至录音键显示（如 `0.32s · 思考中…`）；鼠标中键折叠/展开底部菜单，响应 7 项 DIY 显隐与 3 档陪伴模式；单透明窗内居中气泡支持右键上下拖动（含头顶透明缓冲不裁切）、滚轮独立缩放、背景不透明度与自适应/手动字号设置，以及可开关的左键跨词划选复制（不误触点词查词）；光标轮询仅在命中立绘非透明像素时激活悬停录音快捷键。
- [x] **M4.5 集成与发布**：全仓 217 项测试 100% 跑绿（`nihonco-core` 176 + `nihonco-audio` 15 + `app-tauri` 26），`--no-default-features`、全仓 Clippy 与前端 `typecheck` / `vite build` 全部 0 错 0 警告；新版 NSIS 安装包 `Nihonco_2.0.0-alpha.0_x64-setup.exe` 实测 **38.38 MiB**（40,245,911 字节，SHA-256 `BCCD041C15976335CFB2AF05C305A5EF0E27F342C62A8185E26DF666C807BBBA`），受限资源检查 `0` 越界；本地打标 `v2-m4.5-done` / `v2.0.0-rc.3`。

### M4.6：独立强锚定气泡窗、Live2D 点击摸头互动、百炼云端语音适配与云端 AI ASR（16 项真机体验闭环）
- [x] **Wave 1（核心契约与 Rust 底座，`v2-m4.6-locked`）**：新增独立透明无边框 `bubble` 窗与 Rust 强锚定引擎（随桌宠拖拽 160 Hz 同步跟手、松手自动水平回正居中于桌宠中轴、尺寸限幅 `200×90` 至当前显示器工作区面积 **1/8**，绝不单独乱跑）；Live2D 默认帧率升级为 `60 / 60`；默认窥屏黑名单移除 `Nihonco`；`tts_cloud.rs` 自动适配阿里云百炼 `SpeechSynthesizer`（含情绪指令与 `longanlingxin`/`longanlufeng`）并安全透传服务端真实报错；新增 `asr_cloud.rs`（OpenAI 兼容 `POST /audio/transcriptions`）与全模式 `preview_tts`；补齐常开麦冷启动预热状态 `MicStatusDto.warmingUp` + `mic-warmup-ready`、Whisper `asr-engine-updated`、V1 旧模型探测与目录快捷打开 `open_models_dir`；升级 10 角色精简人设与全套中文风格翻译表。
- [x] **Wave 2 & Wave 3（设置页与独立气泡窗前端）**：全 4 处模型选择升级为自研无障碍 Combobox（替换 `<datalist>`）；视觉模型默认勾选「复用主对话」折叠并高亮提示；语音设置同步共享 `.vvm` 已下载态、展示中文风格名、移除内置模式刷新键、三模式统一试听并支持云端 AI ASR 切换；资源中心顶部统一目录栏/一键打开/复制、V1 Whisper 一键复用、语音包默认折叠、删除所有本地路径长条输入框；独立 `#/bubble` 页面彻底消除横向滚动条，支持普通滚轮竖向滚动、`Ctrl+滚轮` 缩放与半透明百分比角标、四边/四角自由拖边缩放与自动水平回正居中、右键仅上下拖动、左键跨词划选复制与点词查词、智能字号联动及设置页未保存实时预览。
- [x] **Wave 4（桌宠舞台、Live2D 点击/摸头互动与 Release 绿色版验证）**：`PetPage.tsx` 全面接入独立气泡窗，底部菜单改两排（「语音输入」靠下居中、「语法纠错」开关、中键 350ms 防微动连点、常开麦冷启动期间显示「预热中…」并拦截快捷键、录音超时防卡死）；`live2d.ts` 与 `sprite.ts` 实现部位点击（`HitAreas` + 轮廓兜底）、动作/表情自动发现与物理歪头兜底、头部轻抚「摸头杀」、连戳傲娇彩蛋及本地 0 延迟日语短反应 + VOICEVOX 情绪联动；全仓 **223/223 测试通过**、Clippy 0 警告、`typecheck` / `vite build` 0 错误，Release 绿色版 `C:\nihonco\target\release\Nihonco.exe`（26.58 MiB，受限资产 `0` 越界）已就绪；本地打标 `v2-m4.6-done` / `v2.0.0-rc.4`。

### M4.7：Live2D Core 6 紧急修复、全资源拖拽导入、百炼原生 ASR 与 17 项深度体验打磨
- [x] **Wave 1（Rust 底座与契约锁定，`v2-m4.7-locked`）**：`CONFIG_SCHEMA_VERSION: 1 → 2` 一次性迁移（移除旧配置残留的 `"Nihonco"` 隐私关键词并默认隐藏底部场景按钮）；新增气泡自动消失时长（对话 30s / 摸头 10s）、摸头播完冷却（默认 2s）、AI 读音/振假名三档模式（`off` / `light` / `full`）；`asr_cloud.rs` 自动适配阿里云百炼原生多模态同步接口（`qwen-audio-3.0-asr-flash`，Base64 WAV + `X-DashScope-SSE: disable`）；去重 `daily` 场景并为 `cafe`/`travel`/`workplace` 配置地道开场白；新增句型朗读助词清洗 `pattern_speech_text()`（`は→わ`/`へ→え`/`を→お`）及云端 TTS `instructionOverride`；窥屏隐私拦截精确返回命中词 `Skip::Privacy { keyword }`；气泡右键拖动改 Win32 原生垂直拖动线程 `begin_bubble_drag`、边缘缩放单次原子 `SetWindowPos` + 工作区缓存、桌宠+气泡 `BeginDeferWindowPos` 同帧提交 + 3ms 采样；Live2D 导入跳过 `.cmo3`/`.can3` 且多模型 ZIP 优先启用 Pro；新增全局 `import_dropped_resources(paths)` 自动识别解压并热重载引擎。
- [x] **Wave 2A / 2B / 3A / 3B（设置页与独立气泡前端，Track C 协作）**：共享拖拽提示区组件（明示导入后已保存本地副本、可安心删除原下载文件）与设置窗口级 `onDragDropEvent` 接入；Live2D 中文两步官方直链、显式「应用形象」确认键、缺 Core 提示及红色「删除」二次确认（写清仅删本地副本不删源文件）；语音设置顶部醒目保存提示横幅与未保存高亮、百炼 ASR 快捷模型按钮；桌宠设置接入定时/冷却/AI 读音三档（`关闭` / `轻量纠偏（推荐）` / `全句校对（不推荐）`）并彻底修复「随气泡缩放」字号双向同步 Bug；句型卡片新增「朗读句型」「朗读例句」；独立气泡接入 `beginBubbleDrag`、`rAF` 缩放、保留微调字号基准、短气泡自适应水平垂直居中与悬停/选字/查词交互态事件回传。
- [x] **Wave 4（Live2D Core 6 兼容修复、桌宠交互闭环与独立 Release 构建）**：[live2d.ts](file:///C:/nihonco/web/src/avatar/live2d.ts) 等待 Cubism Core 6 异步 WASM 就绪、桥接 `model.renderOrders` → `model.drawables.renderOrders`（兼容 Core 4/5/6）并在 `mount()` 内试渲染首帧，彻底根治导入 Core 6 后桌宠消失；更新 `capabilities/settings.json` 放行两个中文 Live2D 官方网址；`PetPage.tsx` 落地 30s/10s 自动消失 + 悬停/选字/查词/朗读暂停并重置倒计时、触摸 TTS 合成+播放状态锁与播完短冷却、自动看屏静默冷却、朗读防连点、情景切换语音开场白与句型上下文透传；全仓 **231/231 测试通过**、Clippy 0 警告、`typecheck` / `vite build` 0 错误，独立 Release `C:\nihonco\target\release\Nihonco.exe`（26.84 MiB，受限资产 `0` 越界）已就绪；本地打标 `v2-m4.7-done` / `v2.0.0-rc.5`。

---

## 8. 附：V1 核心领域参考对照表（供协作者查阅）

协作者无需翻遍 V1 全部 52 个文件，以下为 V2 必须继承语义的核心业务参考（统一通过 `git show 452f88d:<path>` 或 `v1-baseline` 标签查阅）：
- **朗读规范化**：`agent/speech-text.js`、`tests/speech-text.test.mjs`、`tests/fixtures/speech-readings.json`
- **SRS 与三池词本**：`agent/wordbook.js`、`agent/vocab-daily.js`、`tests/wordbook.test.mjs`、`tests/vocab-daily.test.mjs`
- **句型与判分**：`agent/patterns.js`、`agent/pattern-daily.js`、`agent/example-check.js`、`agent/drill.js`
- **语言守卫与点词**：`agent/lang-guard.js`、`agent/lookup.js`、`agent/furigana.js`、`agent/slang.js`
- **Prompt 与记忆**：`agent/prompt.js`、`agent/turn.js`、`agent/persona.js`、`agent/memory.js`、`agent/memory-extract.js`
