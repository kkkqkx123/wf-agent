# llm-suite 升级到 872a990 的影响分析

> 主仓 `wf-agent` 的子模块 `llm-suite` 原锁定在 `f408ede`（旧状态），远程 `main` 已推进到 `872a990`（"mv mod.rs"）。本文分析升级到新状态需要调整的地方，并记录已完成的适配。

## 一、新状态变化概览

`f408ede..872a990` 是一次**大规模能力升级**：154 个文件、约 2 万行新增，核心是新增四条能力线：

- **WebSocket 传输**（`llm-suite-socket`、`llm-suite-client/src/ws/*`、`codecs/openai_response/ws.rs`）
- **实时语音**（`llm-suite-realtime`，含 OpenAI / Gemini Live / Deepgram / ElevenLabs 协议）
- **语音合成与转写**（`llm-suite-speech`、`llm-suite-transcription`，已加入 workspace）
- **媒体与音频类型**（`llm-suite-common/src/media.rs`、`llm-suite-types/src/audio.rs`）

提交名"mv mod.rs"只是表象；实质是协议层与传输层的横向扩展，因此带来一批**结构体字段与枚举变体的 API 漂移**。

## 二、对 LLM Debug Probe 的直接影响

**结论：probe 自身逻辑无需改动，但 P0 修复在新状态下依然必需。**

- `apply_auth_and_headers` / `endpoint_url` 仍定义在 `codecs/shared/http.rs`，`shared` 在新状态下仍是 `pub(crate) mod shared`，`lib.rs` 仍未导出这两个函数。两个函数体与签名新旧完全一致。
- 因此上一轮的 P0 子模块可见性补丁（`codecs.rs` / `shared.rs` / `lib.rs` 共 3 处）在新状态 `872a990` 上可干净应用，仍是让 `wf-llm` 编译通过的前提。
- probe 的 P1（SSRF 拦截）、P2（保序/去重/语义说明）改动与升级无关，继续有效；probe 单测在新状态下 21 项全部通过。

## 三、升级连带的 API 漂移（非 probe 专属，但阻塞全仓编译）

新状态为支持音频/WebSocket 能力，给多个共享类型增加了字段或变体。主仓所有构造这些类型的位置都需补齐，否则 `E0063`（缺字段）/ `E0004`（非穷尽匹配）。按类型归纳如下：

| 上游变化 | 类型 | 主仓需调整的点 | 取值 |
| --- | --- | --- | --- |
| 新增 `ws: Option<LlmWsTransport>` | `LlmProfile`、`LlmProviderDefinition` | 所有结构体字面量初始化（含测试、插件转换、provider 模板） | 一律 `None`（主仓暂不暴露该能力） |
| 新增 `conversation: Option<WsConversation>` | `LlmRequest` | 所有请求构造点（agent / chat / workflow / 一次性调用 / 测试） | 一律 `None`（HTTP 路径忽略） |
| 新增 `audio_input_seconds`、`audio_output_characters` | `TokenUsageStats` | 所有 usage 统计构造点 | 一律 `None`（主仓 usage 追踪不含音频计费） |
| 新增 `audio_input_per_second`、`audio_output_per_million_chars` | `TokenPricing` | 定价表构造点（static / storage / mapped） | 一律 `None`（现有定价无音频项） |
| 新增枚举变体 `MessageContent::OutputAudio` | `MessageContent` | 所有对块做 `match` 的文本投影/附件收集处 | 与 `InputAudio` 同类处理（占位符或附件） |
| 新增枚举变体 `MessageStreamEvent::Audio` | `MessageStreamEvent` | 流式事件折叠/消费的 `match` | 归入"无 sink 动作"分支（音频由 final message 聚合） |

## 四、已完成的调整与验证

已按上表把主仓全部构造点与 `match` 补齐，共改动约 50 个文件（绝大多数为 `None` 占位或新增一个匹配分支），并：

- 将子模块工作区切换到 `872a990`，应用 P0 可见性补丁；
- `cargo check --workspace --all-targets` **通过**（0 错误）；
- `cargo test -p wf-api --lib llm::probe` **21 项全通过**；
- `Cargo.lock` 自动纳入新增的 `llm-suite-speech` / `llm-suite-transcription`。

所有补齐均取中性值（`None`）或既有同类分支语义，**不改变主仓现有运行时行为**；新增音频/WebSocket 能力仅在上游可用，主仓尚未接入其业务入口。

## 五、两种推进路径

1. **完整升级（已实施）**：子模块指针升到 `872a990` + 全仓 API 适配 + P0 可见性补丁。收益是跟上上游、为后续接入音频/WS 能力铺路；代价是约 50 文件的机械改动。
2. **仅修 probe、不升级**：保留 `f408ede`，只应用上一轮的 probe 修复 + P0 子模块补丁。改动面最小，但无法获得新状态能力，且与上游差距继续扩大。

本次交付按路径 1 生成补丁；若需路径 2，可回退本轮改动并仅使用上一轮 `0001` / `0002` 补丁。

## 六、后续建议

- 为音频/WS 新能力补主仓入口时，再逐项把 `None` 占位替换为真实映射，并补测试。
- 将 `cargo check --workspace --all-targets` 设为子模块升级的强制门禁——本次多轮才收敛，正是因为测试代码里的构造点被主 crate 编译成功所遮蔽。
