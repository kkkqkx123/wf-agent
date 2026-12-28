# Workflow 到达 END 后终态语义加固方案

## 背景与现状

当前引擎的终态判定并不直接绑定"到达 END 节点"，而是把主循环退出等同于执行成功：

- `WorkflowCoordinator::execute_inner` 的主循环在 `current_node_id` 变为 `None` 或 `max_steps` 预算触顶时都会跳出循环，随后统一调用 `compute_final_output`、`entity.state.complete()`、发布 `WorkflowExecutionCompleted`、写 `OnComplete` 检查点，返回成功结果。
- `determine_next_node` / `determine_next_node_without_output` 在"当前节点属于 `end_node_ids`"与"出边为空或条件边全部不匹配"两种情形下返回同一个 `Ok(None)`。
- `end_node_ids` 与 `END`（触发式子流程为 `CONTINUE_FROM_MESSAGE`）节点集合的对应关系只靠图构造方保证，校验层没有强制。
- `compute_final_output` 按收集到的输出个数在"裸值"与"`{end_id: output}` 对象"之间切换形态，但顺序执行只会到达一个终态节点，导致输出契约随声明的 END 数量漂移。
- `WORKFLOW_AFTER` 钩子与 `OnComplete` 检查点在失败、暂停退出时同样触发；完成事件在持久化落盘之前发布。
- 中断信号在最后一个节点执行期间到达时，因循环已退出而不会被再次检查。
- `EndHandler` 维护的 `__completed_{node_id}` 幂等标记与协调器的 `completed_nodes` / `restored_nodes` 跳过机制重复。

设计基线保持不变：END 是执行图的终态边界，终态不可在同一执行实例内继续；需要继续时通过 `rerun` 或新的触发执行派生新执行标识，终态检查点只可查看、不可恢复或分叉。

## 任务清单与修改方向

### 任务 1：严格区分"到达终态节点"与其他循环退出原因

修改方向：

- 将主循环改为显式 `loop`，只有真正到达 `end_node_ids` 中的节点才以 `break` 收敛到完成路径；`max_steps` 预算触顶改为直接返回 `CoordinatorError` 并写明"在到达 END 之前超出步骤上限"，不进入完成收尾。
- `determine_next_node` 与 `determine_next_node_without_output` 先判断当前节点是否为终态节点：是则返回 `Ok(None)`；否则必须选出一条出边，无条件可选或出边为空时返回 `CoordinatorError`（由既有导航失败通道或主循环错误路径落失败态），禁止静默收敛为成功。
- `determine_next_node` 在终态节点上优先短路，不再接受 handler 提议的 `next_node_ids`，确保 END 永远不能向外跳转。
- `skip_completed_node` 用显式分派结果区分"继续执行""跳过当前节点"与"到达终态"，不再把 `current_node_id` 置空后靠下一轮循环隐式判定。

期望结果：`max_steps` 截断、条件边全不匹配、无出边死路均落失败态并带可诊断原因；只有执行到 `end_node_ids` 节点才发布 `WorkflowExecutionCompleted` 并把状态迁移到 `Completed`。

### 任务 2：校验 `end_node_ids` 与终态节点类型的一致性

修改方向：

- 在 `GraphValidator` 中增加终态集合一致性规则：`end_node_ids` 中每个 id 必须存在，且节点类型只能是 `END` 或 `CONTINUE_FROM_MESSAGE`；所有 `END` / `CONTINUE_FROM_MESSAGE` 节点都必须列入 `end_node_ids`，且不得重复。
- 同步修正触发式子流程相关测试中 `end_node_ids` 缺省的构造，使其显式声明 `CONTINUE_FROM_MESSAGE` 终态节点。
- 运行时所有终态判定仍统一走 `GraphTraversal::is_end_node`，校验与执行使用同一份事实来源。

期望结果：图的定义层与执行层对"哪里是终点"不再分歧；畸形 `end_node_ids` 在注册/执行前被拒绝，而不是在运行期产生伪成功或不可达死路。

### 任务 3：统一最终输出契约

修改方向：

- `compute_final_output` 固定为"本次执行到达的最后一个终态节点的原始输出"；若没有终态节点输出则返回 `Null`，不再按输出个数在裸值与 `{end_id: output}` 之间切换。
- 补充单元测试覆盖单 END、多 END 声明、恢复后输出重建等场景。

期望结果：无论图中声明了多少个 END，调用方始终拿到同一形态的终态输出，多 END 分支图与单 END 图的结果解析方式一致；FORK 分支子图的分支结果契约同样收敛为单一形态。

### 任务 4：对齐完成钩子、完成检查点、完成事件与持久化顺序

修改方向：

- `WORKFLOW_AFTER` 钩子与 `OnComplete` 检查点只在成功到达终态时触发；失败、暂停、取消退出不再产生 `ON_COMPLETE` 语义的钩子或检查点。
- `WorkflowExecutionCompleted` 事件移到终态记录持久化之后发布，保证订阅者在收到完成事件时查询持久化记录已为 `Completed`。
- 引擎在迁移到 `Completed` 时同步把终态输出写入 `entity.set_output`，使引擎直连路径与 API 路径的实体输出一致，`resume` 幂等返回缓存结果不再依赖应用层是否额外写入。

期望结果：完成信号、完成钩子、完成检查点与持久化记录严格一致；外部事件订阅者不会读到滞后的 `Running` 记录；终态实体自洽。

### 任务 5：终态提交前执行最后一次中断与超时检查

修改方向：

- 将触发器信号翻译（`process_trigger_effects`）放到每轮分发之前，与已有的中断/墙钟检查相邻；在提交 `Completed` 之前再翻译一次信号并执行一次中断/墙钟检查，使用即将完成的终态节点 id 作为检查上下文。

期望结果：在 END 节点执行期间到达的 Stop/Pause 信号或墙钟超时优先于完成态，不会被静默吞掉；正常无信号时行为不变。

### 任务 6：消除 END 处理器的冗余幂等标记

修改方向：

- `EndHandler` 退化为纯直通，仅返回输入；移除 `__completed_{node_id}` 标记读写。该标记由协调器的 `completed_nodes` / `restored_nodes` 跳过机制完整覆盖，且 END 没有出边、不会参与循环重入。

期望结果：END 处理器不再写入无业务意义的内部变量，幂等职责由协调器单点承担；启动节点与消息节点因存在循环重入场景保持原逻辑。

## 验证要点

- 全量 `cargo clippy --all-targets --all-features -j4` 通过，必要时 `cargo fmt`。
- 重点回归：`wf-workflow` 的路由、循环、FORK/JOIN、EMBED_GRAPH、校验、错误分支、检查点与事件相关测试；`wf-api` 的工作流端到端与恢复/重跑相关测试。
- 新增针对任务 1、任务 2、任务 3 的定点用例：步骤上限截断拒绝成功、条件全 false 拒绝成功、非法 `end_node_ids` 校验失败、多 END 输出形态一致。
