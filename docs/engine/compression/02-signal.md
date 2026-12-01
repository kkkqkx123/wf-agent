# 信号投递与处置

> 位置：`wf-execution-shared/src/context_store.rs`（投递约 610 行，处置分类约 655-678 行），导出见 `lib.rs`。

## 请求载荷

`CompressionSignalRequest` 是一次信号的完整载荷：目标数组、已用热值、预算限额、数组版本、强制标记、消息快照、计划条目、请求级指令、执行标识、可选 agent 循环标识、各发射体的静态钩子定义。调用方只提供采样与快照，请求组装与审计标注收归一处。

## 投递流程

`deliver_compression_signal` 按固定顺序执行：由载荷构造压缩请求，经 `dispatch_compression_signal` 同步分发并返回结果，再按结果标注审计事件，最后把结果与审计事件一起交回调用方，由调用方登记待定状态并锚定飞行。

分发内核语义分三种：观察者否决则在接管前取消；观察者替换则以供给摘要直接落地为完成事件并跳过摘要链；无否决无替换时运行具名接管。agent 目标附带循环标识，走会话自消费；workflow 目标不带，走执行注册表写回。

## 处置分类

`classify_signal_outcome` 把分发结果映射为待定与背压处置：

- `Taken`：接管运行，保持待定计划并锚定飞行；
- `Vetoed`：观察者拒绝，清除待定，不计无接管 streak；
- `Untaken`：无接管，清除待定并计无接管 streak，审计事件保留标记。

`signal_anchors_flight` 是唯一的锚定谓词：只有 `Taken` 锚定。agent 会话与 workflow 变量表走同一谓词。

## 无接管升级

连续无接管计数达阈值（`NO_TAKER_ESCALATION_THRESHOLD = 3`）记错，否则记警告；强制路径的无接管走同一计数的独立措辞。审计事件保留，无背压锚定。
