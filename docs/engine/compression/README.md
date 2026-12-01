# 压缩子系统文档

> 范围：`crates/engine/wf-execution-shared`（决策、信号、会话、跟踪）、`crates/engine/wf-agent`（会话发射与消费）、`crates/engine/wf-workflow`（变量表发射与等待）、`crates/app/wf-runtime/src/trigger_listener/compression/`（摘要执行管线）、`crates/engine/wf-chat`（有界截尾）。
> 定位：预算判定在引擎，摘要执行在运行时监听侧，写回落在会话与变量表，靠版本锚点串起幂等。本目录替代已删除的 `docs/engine/context-compression.md`，按方面拆分；触发时机见 `01-trigger.md`。

## 文档索引

| 文档 | 内容 |
|------|------|
| [01-trigger.md](01-trigger.md) | 触发时机：常规预算触发与强制安全网，agent / workflow / trigger / chat 四路 |
| [02-signal.md](02-signal.md) | 信号投递与处置：请求载荷、分发语义、三种结果与背压锚定 |
| [03-decision-and-plan.md](03-decision-and-plan.md) | 决策、计划与引擎：阈值梯子、计划构建、引擎契约、交接 |
| [04-pipeline.md](04-pipeline.md) | 摘要执行管线：适配、认领、裁剪切片、逐片运行、终态结算 |
| [05-writeback.md](05-writeback.md) | 写回：版本锚点、agent 消费、变量表注册、替换路径 |
| [06-settle-and-escalation.md](06-settle-and-escalation.md) | 等待、分级与升级：结算原语、失败分级、streak 阈值 |
| [07-preflight-and-budget.md](07-preflight-and-budget.md) | 预检、预算与校准：预算推导、精算、偏置、安装点 |
| [08-chat-bounded-mode.md](08-chat-bounded-mode.md) | chat 有界模式：无触发设计、同步截尾与丢弃计数 |

## 一句话总览

压缩分两类触发（常规预算、强制安全网），经同一信号入口投递（`deliver_compression_signal`），异步跑摘要链，版本化写回，下轮结算；`chat` 不参与，只做同步截尾。
