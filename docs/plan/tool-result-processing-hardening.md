# 工具结果处理加固计划

## 背景

上一轮已经统一了工具执行结果到 Tool Message 的主链路：纯文本结果保持文本、富结果保留 blocks、失败结果统一走失败信封、长文本走 spill。本轮针对结果进入历史之后的二次加工继续收敛，重点解决三类问题：

- 丢弃：富媒体 blocks、失败 payload、溢出元数据在 replay / checkpoint / chat 路径丢失。
- 改变类型：历史归一化和 `general` 代理把 `Rich` 降级为 `Text`。
- 截断：富结果文本绕过溢出策略、字符预算绕行数/字节上限、超长单行内联为空、非字符边界截断 panic。

## 任务清单

1. 统一 Tool Message 组装
   - `message_from_execution` 内部应用 `truncated` / `output_path` 元数据。
   - 新增带溢出元数据的 `message_from_result_value_with_overflow`。
   - 移除各调用点重复的元数据搬运，避免遗漏。

2. 溢出策略边界
   - 超长单行至少保留一个按字符边界裁剪的前缀。
   - 字符预算仍受行数/字节上限约束，并按实际保留行数生成 marker。
   - spill 目录不可读时仍保证 inline 内容有界。

3. replay 与 checkpoint 元数据
   - Agent 状态缓存完整结果元数据（result + truncated + output_path）。
   - checkpoint 恢复从 iteration trail 重建同一份元数据。
   - 持久化审计记录补充这两个字段，避免审计与运行时不一致。

4. 富内容历史归一化
   - `normalize_history_for_exposure` 展开代理结果时，富结果按原内容复制，不再序列化成文本。
   - 合并成员结果时，只要存在富块就生成富 ToolResult，保留图片/音频/文件块。
   - 纯文本路径维持现有 JSON 数组合并语义。

5. `general` 代理媒体处理
   - 不再把 base64 序列化进模型文本。
   - 富结果转换为“文本 + 附件描述（类型、mime、字节数）”，避免 token 爆炸。
   - 保持纯文本结果原有的 JSON/字符串语义。

6. MCP 富结果溢出
   - `content` / `contents` 数组中的 `text` 字段逐个应用统一溢出策略。
   - 媒体块原样保留，只截断文本。

7. 其他可靠性修复
   - recap 中的 `String::truncate` 改为按字符边界安全截断。
   - 失败 payload 的额外字段保留到 failure context（超限时由审计原始 payload 兜底）。
   - 失败工具调用也写入审计 result。
   - 蒸馏、本地 fold、后台历史压缩只处理纯文本消息。

## 影响范围

- `crates/engine/wf-tools/src/tool_output.rs`
- `crates/engine/wf-tools/src/tool_failure.rs`
- `crates/engine/wf-tools/src/general_history.rs`
- `crates/engine/wf-tools/src/executor/mcp.rs`
- `crates/engine/wf-agent/src/state.rs`
- `crates/engine/wf-agent/src/coordinator/tool/runner.rs`
- `crates/engine/wf-agent/src/coordinator/tool/general.rs`
- `crates/engine/wf-agent/src/coordinator/iteration/ingest.rs`
- `crates/engine/wf-agent/src/coordinator/iteration/streaming.rs`
- `crates/engine/wf-agent/src/checkpoint/coordinator.rs`
- `crates/engine/wf-agent/src/persistence.rs`
- `crates/engine/wf-execution-shared/src/recap.rs`
- `crates/engine/wf-execution-shared/src/fold_operation.rs`
- `crates/engine/wf-workflow/src/handler/llm/tool_exec.rs`
- `crates/foundation/wf-types/src/agent_execution/record.rs`
- `crates/app/wf-api/src/agent/agent_loop_registry/history.rs`
- `crates/app/wf-api/src/audit.rs`

## 验证计划

- 单元测试：单行超限、字符预算、溢出元数据、replay 元数据、富结果归一化、MCP 富结果文本截断、recap 中文截断。
- `cargo fmt`。
- `cargo check` / `cargo clippy` 覆盖受影响 crate。
