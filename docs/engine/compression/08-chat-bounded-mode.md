# chat 有界模式

> 位置：`wf-chat/src/chat.rs`（截尾约 140 行，预算约 148 行），会话截尾：`conversation_session/history.rs`（约 125 行），后缀规则：`message_ops.rs`（`fitting_tail_len` 约 199 行，`truncate_to_budget` 约 222 行）。

## 无触发设计

`ChatSession` 默认无界加手动重置：不发射任何压缩信号，不跑摘要链，不碰事件总线；历史无限增长，靠 `reset` 手动清理。需要摘要的调用方上送 agent 或 workflow。

## 有界截尾

`configure_budgets` 后进入有界尾部截断：请求组装时同步收窄读投影，只保留预算内最大 fitting 尾部，历史完整保留。`ensure_within_budget` 返回隐藏消息数（零即无变化），`truncate_view_to_tail` 同步返回丢弃数，调用方可直接感知一次组装丢了多少。树驱动走同一后缀规则，返回保留与丢弃两段。
