# 振假名引擎基准评测（Wave 1.1，未完成）

> **状态：未达到交付要求。** 此文件记录本工作树中已执行的可复现实验范围，不能作为口语金集 100–120 句四组横评报告。

## 环境与限制

- 工作树：`v2.1-wave1-engine`，基线 `327f6c0`。
- 本次可执行的对齐单测：`cargo test -p nihonco-core jp::ruby_align --lib`，2 passed。
- 本次无法运行真实 tokenizer 横评：`.dev-runtime/lindera-ipadic` 不存在，且尚未实现/接入 Sudachi Rust tokenizer 或取得外置 `system_core.dic`。完整 workspace test 也被 app-tauri build-script 缺少 `.dev-runtime/voicevox/lib/voicevox_onnxruntime.dll` 阻断。
- 未创建或伪造“真实桌宠口语金集”；因此下列要求指标均留空，不应据此选择 Sudachi Mode。

## 镜像连通性实测（2026-12-07，HEAD）

对 Lindera 官方发布 URL `https://github.com/lindera/lindera/releases/download/v7.2.0/lindera-ipadic-7.2.0.zip` 发出 HEAD：

| 前缀 | 结果 | 说明 |
|---|---|---|
| `https://gh-proxy.com/` | HTTP 200，Content-Length 10,519,912 | 本机此次实测可用；仅验证这一资产 URL，不代表长期可用 |
| `https://ghfast.top/` | 超时 | 不应列入已验证可用清单 |
| `https://mirror.ghproxy.com/` | 连接关闭 | 不应列入已验证可用清单 |

## 四组横向评测

| 实验组 | 样本数 | 读音准确率 | 汉字对齐准确率 | 不变量违规 | 平均耗时 | P95 | 冷加载 | RSS 增量 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| IPADIC + 旧算法 | 未测 | — | — | — | — | — | — | — |
| IPADIC + DP/规则/不变量 | 未测 | — | — | — | — | — | — | — |
| Sudachi Core Mode A + 新算法 | 未实现 | — | — | — | — | — | — | — |
| Sudachi Core Mode B + 新算法 | 未实现 | — | — | — | — | — | — | — |

## 当前实现的范围

共享 Rust DP 对齐器按汉字/数字、假名、其他字符分块，严格消费全量读音；匹配失败时整个 token 不附注音。对 `恋煩い`、`取り扱い`、`お買い物`、`満タン` 的纯逻辑单测通过。它不包含数词与助数词纠偏，也没有与真实词典联测。

## 结论

不能基于当前数据确认 Sudachi A/B 的推荐模式，不能宣称准确率提升或桌宠延迟亚毫秒。需要先补齐 100–120 条经人工标注且明确许可的桌宠口语金集、外置词典及两种 tokenizer，再运行同机评测并替换本报告。
