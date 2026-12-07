# Third-Party Notices

Nihonco V2 源代码适用 [PolyForm Noncommercial License 1.0.0](LICENSE)。项目版权声明见 [NOTICE](NOTICE)。下列组件与资产适用各自的许可证及条款。

## 随 Windows 安装包分发

| 组件 | 许可证与说明 |
|---|---|
| [Tauri 2](https://github.com/tauri-apps/tauri) 与 [Tauri 插件](https://github.com/tauri-apps/plugins-workspace) | MIT 或 Apache-2.0。 |
| [React](https://github.com/facebook/react)、[Zustand](https://github.com/pmndrs/zustand)、[Tailwind CSS](https://github.com/tailwindlabs/tailwindcss) | MIT。 |
| [PixiJS](https://github.com/pixijs/pixijs)、[pixi-live2d-display](https://github.com/guansss/pixi-live2d-display) | MIT。 |
| [VOICEVOX Core 0.16.3](https://github.com/VOICEVOX/voicevox_core/releases/tag/0.16.3) | MIT。安装包提供 Windows x64 C API 动态库。配音技术署名为 VOICEVOX。 |
| [VOICEVOX ONNX Runtime 1.17.3](https://github.com/VOICEVOX/onnxruntime-builder/releases/tag/voicevox_onnxruntime-1.17.3) | 上游 [Microsoft ONNX Runtime](https://github.com/microsoft/onnxruntime/blob/v1.17.3/LICENSE) 为 MIT。随包提供的 VOICEVOX CPU 变体适用发布页的 VOICEVOX ONNX Runtime 使用条款，允许集成分发并须注明 VOICEVOX。使用所生成的音频还须遵守所选声库条款。 |
| [Whisper.net.Runtime.Vulkan 1.9.1](https://www.nuget.org/packages/Whisper.net.Runtime.Vulkan/1.9.1) | MIT。安装包使用其中的 [whisper.cpp](https://github.com/ggml-org/whisper.cpp/blob/master/LICENSE) Windows x64 动态库及 GGML Vulkan、CPU 动态库。 |
| [Lindera](https://github.com/lindera/lindera) | MIT。分词器随程序编译，IPADIC 词典在资源中心另行获取。 |

## 按需下载或由用户导入

| 组件 | 许可证与说明 |
|---|---|
| [VOICEVOX VVM 声库](https://github.com/VOICEVOX/voicevox_vvm) | 适用 VVM 使用条款与对应角色条款。发布合成音频时按角色要求署名，例如 `VOICEVOX:小夜/SAYO`。 |
| [Whisper 模型权重](https://github.com/openai/whisper/blob/main/LICENSE) | MIT。 |
| [IPADIC](https://github.com/lindera/mecab-ipadic/blob/main/COPYING) | 词典适用其 COPYING 中的 NAIST 与 ICOT 条款。 |
| [Open JTalk 1.11 及词典](https://open-jtalk.sourceforge.net/) | Modified BSD。词典归档的 COPYING 包含 NAIST、UniDic 和 Open JTalk 的版权与许可声明。 |
| [sherpa-onnx 1.12.29](https://github.com/k2-fsa/sherpa-onnx/tree/v1.12.29) | Apache-2.0。其 Windows 动态运行库内的 ONNX Runtime 适用 [Microsoft ONNX Runtime 的 MIT 许可证](https://github.com/microsoft/onnxruntime/blob/main/LICENSE)。 |
| [ReazonSpeech v2.1](https://research.reazon.jp/blog/2024-08-01-ReazonSpeech.html) | [ReazonSpeech-k2-v2 ONNX 权重](https://huggingface.co/csukuangfj/reazonspeech-k2-v2) 为 Apache-2.0。训练语料适用 [ReazonSpeech 数据集单独条款](https://research.reazon.jp/projects/ReazonSpeech/)。 |
| [Silero VAD](https://github.com/snakers4/silero-vad/blob/master/LICENSE) | MIT。 |
| [icefall-ja-phoneme-kws-cv25](https://huggingface.co/mitsu-h/icefall-ja-phoneme-kws-cv25/blob/main/THIRD_PARTY_NOTICES.md) | 日语 KWS 权重及运行配置为 Apache-2.0。Common Voice 训练语料有独立条款。 |
| [WenetSpeech KWS 3.3M](https://k2-fsa.github.io/sherpa/onnx/kws/pretrained_models/) | 中文 KWS。发布者的 [ModelScope 模型卡](https://www.modelscope.cn/models/pkufool/sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01) 标注 Apache-2.0。[WenetSpeech 训练语料](https://wenet-e2e.github.io/WenetSpeech/#license)有独立条款与原始音频版权。 |
| [hayamimi-punct-ja-4class](https://huggingface.co/oboroge0/hayamimi-punct-ja-4class) | ReazonSpeech 的可选日语标点模型。权重为 MIT，底座 [ModernBERT-ja-30m](https://huggingface.co/sbintuitions/modernbert-ja-30m) 为 MIT。模型训练使用 [FineWeb-2](https://huggingface.co/datasets/HuggingFaceFW/fineweb-2) 的日语子集 jpn_Jpan，数据许可为 ODC-By 1.0。 |
| [AivisSpeech Engine](https://github.com/Aivis-Project/AivisSpeech-Engine) | LGPL-3.0。AIVMX 声线、引擎用到的 BERT 模型及其他依赖适用各自条款。 |
| [NVIDIA CUDA 12.8](https://docs.nvidia.com/cuda/archive/12.8.0/eula/index.html) 与 [NVIDIA cuDNN 9](https://docs.nvidia.com/cudnn/latest/reference/eula/) | NVIDIA 专有 EULA/SLA。可选 CUDA 加速组件通过资源中心另行获取。 |
| [Live2D Cubism Core](https://www.live2d.com/sdk/) | Cubism SDK Proprietary Software License。由用户从官方 SDK 获取并导入。 |

## Live2D 模型

本仓库**不包含** Live2D 模型文件（`model/` 在 `.gitignore` 中）。示例模型
Hiyori 属于 Live2D Original Character，受
[Sample Data Terms](https://www.live2d.com/eula/live2d-sample-model-terms_en.html)
与 [Free Material License](https://www.live2d.com/eula/live2d-free-material-license-agreement_en.html)
约束：允许使用/发布派生作品，但**未经许可不得再分发素材本身**，且必须标注版权。

如果你使用 Hiyori，请在你的分发物中保留：

```
This content uses sample data owned and copyrighted by Live2D Inc.
```

## 数据

`data/` 下的词表/句型数据来源与许可证见 [data/README.md](data/README.md)。

若某个数据文件不允许再分发，公开仓库中应移除，改为脚本生成或用户自备。
