# 资源生命周期一致性与所有权治理方案

## 1. 背景

`wf-resource` 是声明式资源的统一注册层。`ResourceRegistries` 用多个并发注册表
管理提示词模板（Template）、系统提示词片段（Fragment）、工具描述、触发器、工作流、
节点模板与 Agent 模板；工具定义本身由 `wf-tools::ToolRegistry` 管理，网络后端由
`NetworkRegistry` / `FetchBackendRegistry` 管理。

内置资源经 `register_all` 落地，可声明式装配的资源经 `ResourceAssembler` 生成
`ResourceBundle` 后由 `install_bundle` 落地；插件与内置装配器都汇聚到这一个落地点。

本方案针对现状分析中暴露的资源生命周期一致性问题，给出所有权（owner）模型、
事务化安装、对称卸载与语义统一的治理方案，并按阶段实施。

## 2. 现状问题（本次治理范围）

1. **卸载不对称、可能越权删除**：`install_bundle` 在 `skip_if_exists` 下命中同名
   资源时返回成功但并不实际安装；而 `uninstall_bundle` 按 id 无条件删除。若某 id
   已被预置资源或其他 bundle 占用，卸载会误删他人资源。`ResourceRegistries` 缺乏
   所有权概念，无法判定“谁装的”。
2. **片段级联保护被绕过**：注册侧有 `unregister_fragment_checked` 引用保护，
   但 `uninstall_bundle` 走的是直接 `remove_fragment`，可能删掉仍被模板引用的片段，
   造成悬空引用，直到渲染期才暴露。
3. **安装非事务**：逐项注册、失败只累积到 `Summary`，严格模式下可能遗留“半装”状态。
4. **同名语义不一致**：工具在严格模式下是静默覆盖，而 Agent/工作流模板严格模式下
   报重复失败，同一 bundle 内各类型行为不统一。

以下问题不在本次代码实施范围，记录为后续路线（见第 7 节）：`ToolRegistry` 服务
定位器化、`ResourceRegistries` 字段可见性收窄、`bootstrap_inner` 巨型函数拆分、
工具“定义/描述”双真相源合并。

## 3. 设计

### 3.1 资源所有权模型

- 新增 `ResourceKind` 枚举，标识八类资源（Workflow / Tool / Trigger / Prompt /
  Fragment / ToolDescription / NodeTemplate / AgentTemplate）。
- 新增 `ResourceOwners`，以 `(ResourceKind, id)` 为键记录“安装所有者”字符串
  （插件 id、装配器 id 或测试用 owner）。并发安全，随 `ResourceRegistries` 一并创建。
- 关键规则：**只有本次真正插入成功的资源才登记 owner**；因 `skip_if_exists` 命中
  已存在项而跳过的资源，不登记也不改写既有 owner。这样 `owner` 恒指向真正的安装者。

### 3.2 事务化安装（两阶段）

`install_bundle` 增加 `owner` 参数，并改为两阶段：

- **预检阶段（仅严格模式）**：在不改动任何注册表的前提下，检测各类资源的重复键与
  校验错误（片段分类/内容、提示词模板变量与片段引用、触发器单项校验与竞争域冲突）。
  提示词模板按既有“更新（upsert）”语义处理，命中已存在不算冲突，仅做校验。
  只要预检存在任何失败，整体放弃、不落地任何项，返回全部失败明细——实现严格模式的
  “全有或全无”。
- **落地阶段**：按类型逐项注册；`skip_if_exists` 下命中已存在则跳过并保留原 owner；
  成功插入后登记 owner。触发器先按 owner 语义过滤掉已存在项，再复用
  `register_trigger_candidates` 完成竞争域校验与落地，保证其两阶段语义不变。

### 3.3 对称卸载

`uninstall_bundle` 增加 `owner` 参数：仅当 `ResourceOwners` 记录的 owner 与本次
卸载 owner 一致时才删除，并同步清理 owner 记录；否则跳过。片段删除改走
`unregister_fragment_checked`，仍被模板引用时记录失败并保留片段，杜绝悬空引用。

### 3.4 同名语义统一

工具纳入与其它类型一致的 `skip_if_exists` 语义：命中已存在时跳过，严格模式下由
预检报重复失败，不再静默覆盖。提示词模板保持“更新”语义作为唯一有意的例外。

### 3.5 校验单一来源

- 将片段校验抽取为 `validate_fragment`，`register_fragment` 与安装预检共用。
- 将提示词模板校验 `validate_prompt_template` 提升为 `pub(crate)` 供预检复用。

## 4. 实施阶段

| 阶段 | 内容 | 影响文件 |
|---|---|---|
| 一 | 所有权模型（`ResourceKind`/`ResourceOwners`）+ 校验抽取 | `wf-resource/src/registry.rs` |
| 二 | `install_bundle` 事务化 + 记录 owner | `wf-resource/src/resource_assembler.rs` |
| 三 | `uninstall_bundle` owner 校验 + 片段级联保护 | 同上 |
| 四 | 统一工具同名语义 | 同上 |
| 五 | 适配调用点与导出 | `wf-resource/src/lib.rs`、`wf-runtime/src/plugin_bridge/resources.rs`、`wf-runtime/src/bootstrap/plugin.rs` |
| 六 | 更新/新增单测，`cargo check -p wf-resource` 验证 | `resource_assembler.rs` 测试模块 |

## 5. 兼容性与风险

- **签名变更为破坏性**：`install_bundle` / `uninstall_bundle` 新增 `owner` 参数。
  项目处于开发阶段，按 `AGENTS.md` 不要求向后兼容，直接更新全部调用点即可。
- **调用点**：`plugin_bridge/resources.rs` 以插件 id 作为 owner；`bootstrap/plugin.rs`
  的直连回退路径以内置装配器 id 作为 owner（该路径无卸载流程）；测试统一使用固定 owner。
- **严格模式语义变化**：严格安装改为“全有或全无”。原先“部分成功（如 Agent 重复失败
  但提示词仍 upsert）”的测试预期需随新语义调整。
- **风险控制**：所有改动集中在 `wf-resource` 及两个调用点，不触及外部依赖与公开数据
  结构；owner 记录缺失的历史资源在卸载时默认“非本人所有”，不会被误删，属安全默认。

## 6. 验证

- `cargo check -p wf-resource` 编译通过。
- 新增单元测试覆盖：owner 隔离（同名资源仅原 owner 可卸载）、非 owner 卸载不删他人
  资源、片段被模板引用时卸载失败且保留、严格模式预检失败时整体不落地。

## 7. 后续路线

第 2 节披露的后四项架构治理按独立主题分批推进。其中“`ResourceRegistries` 字段可见性
收窄”已在本次实施（见 7.1）；其余三项作为后续路线保留（见 7.2）。

### 7.1 已实施：`ResourceRegistries` 字段可见性与受控入口

**目标**：把 `ResourceRegistries` 的注册表字段由对外 `pub` 收窄为 crate 私有，外部 crate
的读写统一走受控入口，杜绝外部直接持有并改写底层注册表。

**设计**：

- 字段可见性：`network` / `fetch` / `fragments` / `templates` / `tool_descriptions` /
  `trigger_templates` / `workflows` / `node_templates` / `agent_templates` / `owners`
  由 `pub` 收窄为 `pub(crate)`，crate 内部实现继续直接访问。
- 受控读入口：为七类 `ConcurrentRegistry` 提供同名访问器
  （`fragments()` / `templates()` / `workflows()` / `agent_templates()` /
  `node_templates()` / `trigger_templates()` / `tool_descriptions()`），返回
  `&ConcurrentRegistry<T>`；`network()` / `fetch()` 返回 `&NetworkRegistry` /
  `&FetchBackendRegistry`。外部读取一律经由这些方法，不再触碰字段。
- 受控写入口：外部写入只经 `upsert_*` / `remove_*` 方法；补齐 `register_agent_template`
  以对齐 `register_node_template` / `register_trigger_template` 的严格注册语义。原先把
  三处外部直写（hydrate 持久化 Agent、模板库删除、单执行内冻结模板更新）改为走对应受控
  方法。
- 调用点：同步把 `wf-execution-shared`、`wf-workflow`、`wf-api`、`wf-runtime`、
  `wf-server` 中的字段访问改为访问器调用。

**兼容性**：字段私有化为破坏性变更；按 `AGENTS.md` 开发期不保证向后兼容。访问器返回
底层 `&ConcurrentRegistry`，读语义与原字段一致；写仍以 `upsert_*` / `remove_*` 为唯一
推荐入口。

**验证**：`cargo check -p wf-resource` 通过；依赖 `wf-resource` 的 `wf-execution-shared`
（含测试）编译通过，覆盖跨 crate 访问器调用点适配。

### 7.2 仍待实施

- `ToolRegistry` 中的共享依赖注入槽抽离为独立运行期服务上下文，收窄其职责。
- `bootstrap_inner` 拆分为显式有序的装配阶段，形成可测试的装配流水线与对称 teardown。
- 合并工具“定义（`ToolRegistry`）”与“描述（`tool_descriptions`）”双真相源。
