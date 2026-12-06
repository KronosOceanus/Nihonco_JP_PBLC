# 贡献指南

感谢愿意参与 Nihonco V2。提交较大改动前，**请先开 Issue 说明动机与边界**，避免重复劳动。

## 开发环境

目前 V2 桌面端面向 Windows x64（Tauri v2 + Rust workspace + React/Vite）。详细的工具链准备、运行时拉取（`.dev-runtime`）与构建启动步骤见 [README.md](README.md)。

模块职责、数据流与修改禁区见 [代码资产目录](docs/V2-ASSET-MAP.md) 与 [V2 架构地图](ARCHITECTURE.md)。

## 许可证

本项目采用 PolyForm Noncommercial License 1.0.0（禁止商业使用，source-available），条款见 [LICENSE](LICENSE)。
提交 PR 即表示你同意贡献内容按同一许可证发布。

## 提交前必须通过的门禁

```powershell
cargo check --locked -p nihonco-core --no-default-features
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
npm.cmd --prefix web run typecheck
$webTestFiles = @(Get-ChildItem -LiteralPath '.\web\tests' -Filter '*.test.mjs' -File |
    Select-Object -ExpandProperty FullName)
node --experimental-strip-types --test @webTestFiles
```

- 修改 Rust IPC 命令或 DTO 后，运行 `cargo test --locked -p app-tauri export_typescript_bindings` 重新生成 [web/src/bindings.ts](web/src/bindings.ts)（严禁手改）。
- 修改核心业务规则、记忆边界或语音引擎逻辑时，请补充对应单测。

## 严禁提交的内容

- 任何密钥、API Key、`.env` 或个人 `config.json` / `nihonco.db`
- 构建与本地运行目录：`target/`、`.dev-runtime/`、`web/dist/`、`web/node_modules/`
- 大型或第三方专有资产：`.vvm`、`.onnx`、`ggml-*.bin`、`.aivmx`、`AivisSpeech-Engine`、词典归档、Live2D 模型、`live2dcubismcore.min.js`

资产分发三层边界详见 [docs/V2-ASSET-MAP.md](docs/V2-ASSET-MAP.md)。

## PR 检查清单

- [ ] 说明改动动机、影响范围与验证结果
- [ ] 上述 Rust / Clippy / 前端类型检查与测试全部通过
- [ ] `crates/nihonco-core` 保持平台无关（`--no-default-features` 0 警告）
- [ ] 如有行为或模块边界变化，同步更新文档
- [ ] 未包含密钥、个人路径、学习数据或第三方受限资产
