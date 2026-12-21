# 动态上下文处理逻辑说明

> 范围：`crates/engine/wf-execution-shared/src/agent_prompt/` 全部子模块（`stable_header`、`runtime_context`、`volatile_tail`、`project_instructions`、`tail_ops`、`prompt_update`）、`crates/engine/wf-agent/src/agent_request.rs` 的逐请求组装、`crates/foundation/wf-types/src/dynamic_context.rs` 的配置类型。
> 定位：说明文档，梳理"动态上下文"在当前实现中的四类处理逻辑，回答每类内容的落点、更新时机、比较方式与历史待遇。
> 基准：仓库当前工作区状态（含未提交的提示词运行时治理改动；基线提交 `9ddd8db6`）。关联文档：[运行时修改系统提示词的处理说明](prompt-runtime-update.md)、[提示词运行时变更治理计划](../plan/prompt-runtime-governance.md)。

## 0. 核心结论

"动态上下文"不是一个统一机制，而是按变化性质分成的四类通道，配置开关同名（同属 `DynamicContextConfig`）但运行语义完全不同：

| 类别 | 内容 | 落点 | 更新时机 | 是否入会话历史 | 变化判定 |
|---|---|---|---|---|---|
| 指令性动态段 | 自定义段落、项目指令链（AGENTS.md） | 稳定头部（system 消息正文） | 任务边界按策略采纳 | 是（头部正文一部分） | 渲染全文字节比较 + 分段指纹分类 |
| 运营性动态段 | 环境、静态技能清单、工作流清单、技能元数据、MCP 摘要 | 头部之外的尾插声明（user 角色标记消息） | 首次锁定基线，后续仅增量通知 | 是（只追加，不改写） | 段落指纹比较，通知按条目/字段增量 |
| 易变动态段 | 当前时间、todo、pinned 文件、工作区树、custom_data | 每请求重建的尾巴（user 角色标记消息） | 每请求重渲染 | 否（只存在于请求副本） | 不判定，直接重建 |
| 增量通知 | 提示词采纳说明、项目指令漂移、路径授权、工具变更 | 内联或尾部标记消息 | 按各自触发点重建 | 部分（采纳说明随采纳入历史，其余仅请求副本或当轮） | 不判定，按状态重算 |

核心原则：稳定的留在前缀且受保护，高频变化的下沉到尾巴且不落库，运营状态只追加通知不重发全文。

## 1. 配置开关对照

`DynamicContextConfig` 的每个开关映射到Exactly一类通道，不存在跨类开关：

| 配置字段 | 通道 | 说明 |
|---|---|---|
| `include_project_instructions` | 指令性 | 项目指令链进入稳定头部（整链合成一个段落） |
| `custom_sections` | 指令性 | 配置给定的自定义段落（按 key 排序后前置拼入头部） |
| `include_environment_info` | 运营性 | 环境段（平台、架构、工作目录、家目录） |
| `include_skills` | 运营性 | 静态技能清单；`skill` 工具可用时让位给技能元数据段（二者不重复呈现） |
| `include_workflows` | 运营性 | 工作流清单 |
| `include_current_time` | 易变性 | 每请求取当前时钟 |
| `include_todo_list` | 易变性 | todo 变量快照 |
| `include_workspace_files` | 易变性 | 工作区文件树变量快照 |
| `include_pinned_files` | 易变性 | pinned 文件变量快照 |
| `custom_data` 变量 | 易变性 | 变量本身存在即纳入（无独立开关），按键排序渲染 |

## 2. 任务边界组装管线

每次任务边界（直连新一轮 run、workflow 节点执行入口）由单一入口 `assemble_agent_prompt`（`agent_prompt.rs`）产出三类结果，再经 `apply_assembled_prompt_with_adoption`（`tail_ops.rs`）落地：

1. **稳定头部**（`stable_header.rs: build_stable_header_full`）：基础提示词（inline 或模板渲染）与指令性动态段拼接，同时产出分段指纹与渲染出处记录。
2. **运行态上下文**（`build_runtime_context`）：环境、技能清单、工作流清单、技能元数据、MCP 摘要按固定顺序渲染为 `RuntimeContext`（每段带条目集合），独立于头部候选——基础提示词渲染失败时它仍照常组装与声明。
3. **易变输入快照**（`capture_dynamic_context_inputs`，`volatile_tail.rs:14`）：按开关从变量源抓取 todo、pinned、工作区树、custom_data 的当前值，封装为 `DynamicContextInputs` 随 loop 配置传入执行实体；时间不在快照内。

落地规则：头部按采纳决策插入或替换（见关联文档）；通知类消息先清掉旧副本再按位重插；运行态声明按增量规则追加（见第 4 节）；易变尾巴在此阶段**不写入会话**。

## 3. 指令性动态段（稳定头部内）

- **自定义段落**：`custom_sections` 按 key 排序后经 `build_system_context` 包裹拼接，排在基础提示词之前；每段以 `custom:{key}` 为键记录内容指纹（blake3）。
- **项目指令链**（`project_instructions.rs`）：发现顺序为全局配置目录的 AGENTS.md 领头，其后从仓库根（首个含 `.git` 的祖先目录）到工作目录逐层追加，近者最后；同文件多次出现（包含软链）只保留最近一段。合并方式为逐文件加出处标题后拼接（hit-chain，不覆盖合并），单文件与总链均有字符预算，截断处留标记。无工作目录时整链跳过，绝不回退到进程 cwd。
- **指纹**：项目指令段以合并后文本的 blake3 记为 `project_instructions`，基础提示词记为 `base`。参与变化分类的判定口径见关联文档；此处只需知道：该段变化属于指令变化，受三态策略治理，run 内与 execution 内冻结（见关联文档第 3 节）。

## 4. 运营性动态段（基线锁定 + 增量通知）

### 4.1 段落构成与组装条件

顺序固定（保证重复渲染字节稳定），每段同时携带条目集合（`RuntimeSection.entries`）：

| 段落 | 组装条件 | 条目单位 |
|---|---|---|
| `environment` | `include_environment_info` | 字段行（Platform / Architecture / Working directory / Home directory） |
| `skills` | `include_skills` 且 `skill` 工具不在可用池 | 技能行（名称：描述，已排序） |
| `workflows` | `include_workflows` 且注册表可达 | 工作流行（名称：描述，已排序） |
| `skill_metadata` | `skill` 工具可用且有启用技能 | 技能行（名称：描述，已排序） |
| `mcp` | 可用池含 `use_mcp` 或 `mcp_` 前缀工具且有已连服务器 | MCP 内容行 |

### 4.2 锁定与通知语义（`runtime_context.rs`）

- **首次声明即锁定基线**（`render_initial`，第 74 行）：会话中第一条声明列出全部段落全文，并明示"此声明是本会话锁定基线，后续变化以增量通知到达"。基线消息永不改写、永不删除。
- **后续变化只发增量通知**（`render_update`，第 99 行）：以最近一条声明的指纹为对照，只通知变化部分：
  - 清单类段落（skills、workflows、skill_metadata、mcp）：`delta_block`（第 162 行）只列新增/移除的条目行，细节由工具按需发现；
  - 环境段：`environment_delta_block`（第 208 行）按字段给出旧值到新值（如 `Working directory: /a -> /b`），且在开头声明执行底座已变更、此前路径引用属历史事实；
  - 段落整体消失：通知该段落已失效（"Unavailable"），不重发旧内容。
  - 通知头统一声明基线保持不变、被取代段落自此对执行失效。
- **旧声明回退**：若最近声明没有条目元数据（早期格式），变更段落回退为全量新内容通知一次，条目集合建立后恢复增量。
- **压缩后重基线**：历史压缩折叠掉全部声明后，下一个任务边界重新发出完整声明作为新基线——这是唯一允许的全量重发。
- **判定与渲染分离**：变化判定只看段落指纹（`runtime_sections` 元数据）；条目集合（`runtime_entries` 元数据）只是通知渲染的输入，不参与判定。指纹相同则不追加任何消息。

### 4.3 跨主机续跑示例

会话在 A 操作系统上形成基线声明（含 A 的平台与工作目录），检查点被恢复到 B 操作系统继续：稳定头部仍按边界策略处理（指令段变化走采纳流程），运营侧不重发基线，而是追加一条通知——环境字段显示平台与工作目录的新旧值并声明底座变更，清单类段落若注册表不同只列增删条目。模型看到的是"基线 + 一条底座变更通知"的可排序历史，不存在两份并列的现状环境段。工具执行以新值（当前宿主事实）为准，历史消息里对旧路径的引用保持历史语义。

## 5. 易变动态段（每请求重建）

- **快照与时钟分离**：todo、pinned、工作区树、custom_data 在任务边界抓取为变量快照（`DynamicContextInputs`）；当前时间每请求现取，不进快照。
- **逐请求渲染**（`build_volatile_tail_from_inputs`，`volatile_tail.rs:53`）：loop 每次构造模型请求时，从快照变量与当前时钟渲染尾巴，作为标记为 `dynamic_context` 的 user 消息追加到**请求副本**末尾（`agent_request.rs: append_volatile_tail`）。
- **不入历史**：存储的历史、检查点与 transcript 永不含易变尾巴；入口规范化与逐请求组装都先剥离遗留的 `dynamic_context` 消息（导入历史出现此类消息视为陈旧副本直接丢弃）。
- **快照的时效边界**：快照在任务边界抓取，run 内变量源的变化（如工具回写的 todo）要到下一任务边界才进入快照；这是已知的结构性限制（实时变量源接入属独立设计）。时间是唯一的例外，每请求刷新。

## 6. 增量通知类消息（与动态上下文的区别）

通知类消息不是上下文数据的载体，而是状态变化的解释，分为两类：

| 通知 | 键 | 位置 | 生命周期 |
|---|---|---|---|
| 系统提示词采纳/移除说明 | `prompt_update` | 内联于头部之后 | 随采纳写入历史；组装时按当次决策重建，同键不累积 |
| 项目指令漂移提示 | `project_instructions_drift` | 请求副本内联 | 每请求按签名/指纹重算，只存在于请求副本 |
| 路径授权说明 | `authorization` | 请求副本尾部 | 每请求按耐久授权状态重建，只存在于请求副本 |
| 工具变更公告 | `tool_change` | 请求副本尾部 | 按冻结快照与当前暴露的差异重算 |

共同规则：同键通知互斥（新副本替换旧副本）、从不进入稳定头部正文、不参与提示词变化比较。

## 7. 两个容易混淆的边界情形

- **技能元数据锚点**：基础提示词模板中的 `{SKILLS_METADATA}` 锚点在组装阶段被移除——技能展示已移到运营声明（`skill_metadata` 段），锚点永不以字面形式到达模型。
- **可发现工具元数据**：`{DISCOVERABLE_TOOLS_METADATA}` 锚点在逐请求组装时于请求副本的 system 消息内替换或追加，内容由 loop 入口冻结的暴露快照决定（同轮字节稳定）；注册表漂移时冻结快照优先并另附工具变更公告，采纳等到下一 loop 边界。此为"每请求注入但内容冻结"的混合形态，不属于上述任何一类通道。

## 8. 关键代码索引

| 内容 | 位置 |
|---|---|
| 组装入口与三路产出 | `crates/engine/wf-execution-shared/src/agent_prompt.rs`（`assemble_agent_prompt`） |
| 稳定头部与指令段、运行态段组装 | `crates/engine/wf-execution-shared/src/agent_prompt/stable_header.rs` |
| 项目指令链发现/合并/签名 | `crates/engine/wf-execution-shared/src/agent_prompt/project_instructions.rs` |
| 基线与增量通知 | `crates/engine/wf-execution-shared/src/agent_prompt/runtime_context.rs` |
| 易变快照与逐请求渲染 | `crates/engine/wf-execution-shared/src/agent_prompt/volatile_tail.rs`、`crates/engine/wf-agent/src/agent_request.rs` |
| 落地与通知位序 | `crates/engine/wf-execution-shared/src/agent_prompt/tail_ops.rs` |
| 配置类型 | `crates/foundation/wf-types/src/dynamic_context.rs` |
