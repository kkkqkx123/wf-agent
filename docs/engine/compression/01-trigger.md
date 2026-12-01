# 触发时机

> 两类触发：常规预算触发与强制安全网。均为发射语义，不阻塞当前请求；实际压缩异步执行，下轮结算。

## 共用门控

所有发射点共用 `context_store.rs` 的纯门控（约 535-556 行）：

- `regular_emit_allowed`：版本守卫通过、非嵌套压缩、预算有效三者合取；
- `unknown_window_holds`：常规路径在模型窗口未知时一律保持，恢复交给强制兜底；
- `reader_hot`：读侧热估计（稳定投影加本请求开销再校准）；
- `writer_hot`：写侧热估计（稳定投影加偏置，无请求开销）。

## agent 常规触发

位置：`wf-agent/src/coordinator/iteration/compression.rs`（`record_usage_and_compression` 约 298 行，`record_compaction_decision` 约 376 行）。

每次 LLM 返回后结算用量并决策，需同时满足用量跟踪开启、上下文限额已知、压实窗口已知，否则直接返回。决策内刷新热估计，以同一热样本做阈值比较与信号上报。`decide_compaction` 给出保持、压实、交接、丢最老活跃块四种走向；背压合并保证同版本不叠加发射；引擎 `compact_if_needed` 返回空即保持，`Replace` 走宿主立即校验写回，`View` 走 `emit_compaction_signal`（约 581 行）异步发射。

## agent 强制触发

位置：同文件 `publish_forced_compression`（约 164 行），调用点在阻塞与流式 LLM 调用。

服务商以超长拒绝实际请求时发射：强制标记为真、走无状态计划、不查规划建议、无请求级指令。同一版本已发射则跳过；发射前登记待定计划使强制结果可匹配；引擎 `compact_region` 无计划时回退共用 `forced_stateless_plan`。

## workflow 读侧触发

位置：`wf-workflow/src/handler/llm/token_budget.rs`（`emit_token_usage_events` 约 435 行）。

每次 LLM 响应后按声明数组逐个检查：共享动态开销只算一次，各数组叠各自投影后统一校准；逐数组过版本守卫、飞行合并、窗口分支（未知即保持）、引擎计划、信号投递与处置。工作流无块表，属单摘要形态。

## workflow 写侧触发

位置：同文件 `maybe_emit_writer_compaction`（约 625 行）与 `maybe_emit_post_node_compaction`（约 749 行），触发器路径见 `handler/trigger/coordinator.rs`（约 400-470 行）。

不产请求但增长数组的节点（agent 循环导出、上下文处理、聚合、用户交互）只发射不等待，热估计用 `writer_hot`。节点后兜底扫描全表，长写链无读节点时仍不静默增长。触发器路径与读侧同形。

## workflow 强制触发

位置：`wf-workflow/src/handler/llm/events.rs`（约 101 行）。

超长拒绝时对首个声明数组发射，计划来源与 agent 强制同源（引擎无状态计划或回退函数），处置走 `apply_workflow_disposition`。

## chat：无触发

`wf-chat` 默认不发射任何信号、不跑摘要链，见 `08-chat-bounded-mode.md`。有界模式只在请求组装时同步截尾。

## 结算配对

发射只锚定飞行，等待发生在下一轮：agent 在下次迭代头部（`settle_compression_flight` 约 16 行），workflow 在下一 LLM 节点头部逐目标等待（`await_compression_settle` 约 769 行）。写侧发射的等待由下一个读节点完成。
