# 振假名引擎基准评测（Wave 1.1，未完成）

> **状态：未达到交付要求。** 此文件记录本工作树中已执行的可复现实验范围，不能作为口语金集 100–120 句四组横评报告。

## 环境与限制

- 工作树：`v2.1-wave1-engine`，基线 `327f6c0`。
- 本轮已实现 IPADIC/Sudachi Core tokenizer，并使用本机外置词典分别运行 tokenizer 冒烟测试；这不是 100–120 句口语金集评测。
- 当前 `cargo test --workspace`：core 317 passed / 1 ignored，audio 99 passed / 4 ignored，app-tauri 111 passed / 8 ignored。Tauri 构建需要本机调试资源；当时用空 DLL 占位文件满足资源收集，故不代表这些 DLL 可运行。
- Sudachi `Mode A` / `Mode B` 均有实现，但没有以金集对比，默认 Mode B 尚未被 benchmark 证实优于 Mode A。
- 未创建或伪造“真实桌宠口语金集”；因此准确率、对齐率和性能指标仍留空。

## 镜像连通性实测（2026-12-07，HEAD）

对 Lindera 官方发布 URL `https://github.com/lindera/lindera/releases/download/v7.2.0/lindera-ipadic-7.2.0.zip` 发出 HEAD：

| 前缀 | 结果 | 说明 |
|---|---|---|
| `https://gh-proxy.com/` | HTTP 200，Content-Length 10,519,912 | 本机此次实测可用；仅验证这一资产 URL，不代表长期可用 |
| `https://ghfast.top/` | 超时 | 不应列入已验证可用清单 |
| `https://mirror.ghproxy.com/` | 连接关闭 | 不应列入已验证可用清单 |
| `https://ghproxy.net/` | 超时 | 不应列入已验证可用清单 |
| `https://ghproxy.cc/` | 连接关闭 | 不应列入已验证可用清单 |
| `https://ghproxy.cn/` | 连接关闭 | 不应列入已验证可用清单 |
| `https://ghp.ci/` | 连接关闭 | 不应列入已验证可用清单 |
| `https://gh.api.99988866.xyz/` | TLS 安全通道失败 | 不应列入已验证可用清单 |

## 四组横向评测

| 实验组 | 样本数 | 读音准确率 | 汉字对齐准确率 | 不变量违规 | 平均耗时 | P95 | 冷加载 | RSS 增量 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| IPADIC + 旧算法 | 未测 | — | — | — | — | — | — | — |
| IPADIC + DP/规则/不变量 | 未测 | — | — | — | — | — | — | — |
| Sudachi Core Mode A + 新算法 | 未测（实现已接入） | — | — | — | — | — | — | — |
| Sudachi Core Mode B + 新算法 | 未测（实现已接入） | — | — | — | — | — | — | — |

## 当前实现的范围

共享 Rust DP 对齐器按汉字/数字、假名、其他字符分块，要求全量消耗读音；无法对齐或读音含非法字符时整词不附注音。已对 `恋煩い`、`取り扱い`、`お買い物`、`満タン` 增加纯逻辑测试。数字展开和常见助数词规则已补入，数字＋`日` 保持原文交给分词器；这些规则尚未由金集验证。

## 结论

不能基于当前数据确认 Sudachi A/B 的推荐模式，不能宣称准确率提升或桌宠延迟亚毫秒。需要先补齐 100–120 条经人工标注且明确许可的桌宠口语金集、外置词典及两种 tokenizer，再运行同机评测并替换本报告。
