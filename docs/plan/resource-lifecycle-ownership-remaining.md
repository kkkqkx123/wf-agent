# 资源生命周期治理·剩余任务设计方案与实施记录

> 承接：`docs/plan/resource-lifecycle-ownership.md`。该文已落地资源所有权模型、事务化安装、
> 对称卸载、同名语义统一、校验单一来源，以及 `ResourceRegistries` 字段私有化与受控入口
> （其 7.1）。本文覆盖其 7.2 明确保留的三项架构治理。
>
> 状态：**三项均已实施并通过编译验证**。

## 1. 范围

`resource-lifecycle-ownership.md` 7.2 保留的三项剩余任务：

1. `ToolRegistry` 的共享依赖注入槽抽离为独立运行期服务上下文，收窄其职责。
2. `bootstrap_inner` 拆分为显式有序的装配阶段，形成可测试装配流水线与对称 teardown。
3. 合并工具“定义（`ToolRegistry`）”与“描述（`tool_descriptions`）”双真相源。

三项均以语义正确性与明确性为最高优先级，按开发期约定不考虑向后兼容。

## 2. 项一：`ToolRegistry` 服务上下文抽离

### 2.1 现状

`ToolRegistry` 同时承载工具定义存储/执行器解析（本质职责）与七个运行期共享依赖注入槽
（`builtin_callback`、`skill_loader`、`mcp_manager`、`acp_manager`、`shell_config`、
`sandbox`、`tool_metrics`），每个槽为 `Arc<Mutex<Option<Arc<..>>>>`，执行器工厂逐个捕获，
注册表职责膨胀、扩展点分散。

### 2.2 设计决策

- 在 `wf-tools::registry` 新增 `ToolServices`，集中承载上述七个注入槽（内部仍用
  `std::sync::Mutex<Option<Arc<..>>>`，并发语义不变）。
- `ToolRegistry` 以单一 `services: Arc<ToolServices>` 取代七个独立字段；工具表、执行器工厂表、
  处理器映射保留在注册表（属注册表自身状态，非外部注入服务）。
- 执行器工厂改为捕获一个 `Arc<ToolServices>`，构造执行器时经服务访问器读取依赖。
- 对外 API 零变化：`ToolRegistry` 上的 `set_*` / 读取方法保留为薄委托，转发到
  `self.services`，跨 crate 调用点无需改动。

### 2.3 备选与取舍

彻底改造全部调用点（直接传 `ToolServices`）职责更纯但涉及 30 余处跨 crate 回归；采用
“内部抽离 + 对外委托”既收窄注册表内部职责，又把破坏面收敛在 `wf-tools` 内部，为优选。

### 2.4 实施状态

- **已完成**：`ToolServices` 引入、七个注入槽字段收窄为单一服务句柄、执行器工厂改造、
  对外 `set_*`/getter 委托保留。
- **验证**：`cargo check -p wf-tools` 通过。

## 3. 项二：`bootstrap_inner` 装配阶段化与对称 teardown

### 3.1 现状

`wf-runtime::bootstrap::inner::bootstrap_inner` 为约 980 行单函数，虽以 Stage 注释标注顺序，
但所有阶段变量在同一作用域线性铺开、难以测试；teardown 集中于 `shutdown.rs`，与装配顺序
缺乏显式映射。

### 3.2 设计决策

- **显式装配阶段类型**：新增 `BootstrapPhase` 枚举，固化 8 个有序阶段
  （Foundation / Storage / Services / Tooling / ModelAndResources / ExecutionDispatch /
  TriggerSubsystem / FileCheckpoint），声明顺序即装配顺序。
- **装配台账**：新增 `AssemblyLedger`，在 `bootstrap_inner` 每个阶段边界调用 `mark_complete`
  记录完成，并随 `Runtime` 保存。台账是装配顺序的显式、可测试表示（含单测）。
- **对称 teardown**：`Runtime::shutdown` 不再手写固定清理序列，而是遍历
  `assembly_ledger.teardown_order()`（逆装配序），逐阶段调用 `teardown_phase` 释放该阶段资源；
  未装配阶段不被触碰；台账为空时回退为完整逆序，确保彻底关闭。
- **决策理由**：以台账显式表达“阶段 + 顺序”，使装配与关闭同构；`teardown_phase` 以阶段为
  单位替代单一超长关闭函数，提升可维护性与可测试性。
- **风险控制**：阶段标记插入现有代码的阶段边界，不改变各阶段内部调用顺序与错误语义；
  各阶段内部释放顺序沿用既有已验证顺序。

### 3.3 影响文件与验证

- 影响文件：新增 `crates/app/wf-runtime/src/bootstrap/phase.rs`；`bootstrap.rs`（声明模块）、
  `bootstrap/runtime.rs`（`Runtime` 增 `assembly_ledger` 字段）、`bootstrap/inner.rs`
  （台账创建、阶段标记、随 `Runtime` 持久化）、`bootstrap/shutdown.rs`（按台账逆序的
  `teardown_phase`）。
- 验证：`cargo check -p wf-runtime` 通过；`phase` 台账单测覆盖完成标记幂等、逆序拆解与空台账
  回退。

### 3.4 实施状态

- **已完成**：`BootstrapPhase`/`AssemblyLedger`（含单测）、`bootstrap_inner` 阶段标记与台账
  持久化、`shutdown` 按台账逆序的对称 teardown。
- **验证**：`cargo check -p wf-runtime --lib` 通过。

## 4. 项三：工具“定义/描述”双真相源合并

### 4.1 现状

工具存在两套并行表示：定义侧 `ToolRegistry.tools: Tool`（description、参数 schema、
metadata，供执行/校验与渲染使用），描述侧 `ResourceRegistries.tool_descriptions:
ToolDescriptionData`（LLM-facing 类型串/分类/参数说明/tips/examples）。预定义工具虽已由
`ToolDefinition` 同时生成二者，但两张注册表在运行期独立存储、可各自演化；自定义与插件路径
可注入与工具定义不一致的描述，形成漂移与冗余。

### 4.2 设计决策

- **定义侧为唯一真相源**：`Tool`（及预定义单一来源 `ToolDefinition`）是工具的规范定义；
  `ToolDescriptionData` 降级为从 `Tool` 派生的只读视图。
- **派生入口 `ToolDescriptionData::from_tool`**：从 `Tool` 的 `description`、参数 schema
  （类型/必填/说明/默认值）与 `metadata.category` 推导描述主体；`tips`/`examples` 是
  工具定义之外的补充，由上层附加。
- **预定义收敛**：`ToolDefinition::description_data` 改为基于 `tool_def()` 经 `from_tool`
  派生，仅在此之上附加 `tips`/`examples`，使预定义的 schema 与描述天然同源。
- **注册侧强制派生**：`install_bundle` 与 `custom/register` 在写入 `tool_descriptions` 前，
  若 `ToolRegistry` 中存在同名工具定义，则以 `from_tool(工具)` 重建描述主体（仅保留
  `tips`/`examples`），杜绝描述脱离定义漂移；无对应工具时保留原描述（历史/纯声明条目降级）。
- **决策理由**：以派生函数为单点，让“描述恒等于其工具定义的派生”，消除“两处都能写描述”的
  漂移源；注册表保留为物化视图以兼容需要 `ToolDescriptionData` 形状的外部消费者。

### 4.3 影响文件与验证

- 影响文件：`crates/foundation/wf-types/src/tool_description.rs`（新增 `from_tool`）、
  `crates/engine/wf-tools/src/predefined/schema.rs`（`description_data` 改为派生）、
  `crates/engine/wf-resource/src/resource_assembler.rs`（`install_bundle` 注册前派生）、
  `crates/engine/wf-resource/src/custom/register.rs`（自定义注册派生）。
- 验证：`cargo check -p wf-resource` 通过（含 `wf-types`/`wf-tools`/`wf-resource`）。

### 4.4 实施状态

- **已完成**：`from_tool` 派生、`description_data` 派生收敛、`install_bundle` 与
  `custom/register` 注册侧强制按工具定义派生。
- **验证**：`cargo check -p wf-resource` 通过。

## 5. 交付与验证口径

- 三项均已完成代码实施并通过编译验证：项一 `cargo check -p wf-tools`；项三
  `cargo check -p wf-resource`；项二 `cargo check -p wf-runtime --lib`。
- 全部改动以 git 变更生成完整 patch 交付到工作区。

## 6. 风险与开放项

- 项二以“台账 + 阶段化 teardown”表达显式阶段与对称关闭；各阶段内部释放顺序沿用既有已验证
  顺序，若后续某阶段内部释放依赖变化，需同步 `teardown_phase` 对应分支。
- 项三中“仅有描述、无对应工具定义”的历史/纯声明条目在注册时保留原样（降级但兼容），
  若未来要求严格同源，可在入库前先创建占位工具定义再从之派生。
- `tool_descriptions` 作为物化视角保留，`Tool` 为唯一可写真相源。
