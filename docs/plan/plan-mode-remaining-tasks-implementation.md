# Plan 模式剩余任务细化实现方案

> 状态：**已实现（对应本轮代码修改）**。
> 前置设计：`docs/plan/persistent-directory-policy-and-plan-mode-design.md`。
> 范围：在不合并 dev-workflow、不引入任何时间限制的前提下，关闭上一轮实现中明确披露的剩余缺口。

## 1. 剩余任务清单与问题分析

上一轮落地了目录策略契约、会话文档认领、作用域合成、插件声明与全链路无超时，但仍留下五处影响 plan 模式完整性的缺口：

| # | 剩余问题 | 影响 | 本轮方案 |
|---|----------|------|----------|
| 1 | 绑定变量只写入 `input` JSON，planner / 脚本 / 审批门用 `${input.plan_path}` 引用，且 API 执行路径未把 `input` 写入引擎变量表 | 节点模板依赖 `input` 前缀；脚本与审批门在 API 路径下可能拿到未替换的占位符 | 绑定结果提升为顶层执行变量，并在执行前把 `input` 与 `plan_path` / `plan_session_dir` 写入共享实体 |
| 2 | 节点级 `file_scope` 已能合并，但模板完全未声明；脚本节点使用 `sandbox.mode = Disabled` | planner 与脚本共享同一份执行写前缀，脚本和 agent 都能写 `.state`；沙箱约束被关闭 | 节点作用域支持严格变量插值；planner 收窄为只写 plan 文档；脚本按节点收窄写前缀并改用 `Strict` |
| 3 | `checkpoint.ignore` 只进契约，未接入 `ScanConfig`；`ignored` 之外没有任意子路径排除 | 策略声明 `checkpoint.ignore: [".state/**"]` 不生效（依赖 `.state` 硬编码），未来 `.wf/report/drafts/**` 等排除无法配置 | 把策略忽略模式合成为工作区相对 gitignore 模式，随 `file_scope` 携带，执行级检查点管理器克隆时写入 `custom_ignore_patterns` |
| 4 | `tracked` 区无法覆盖工作区 `.gitignore` | 仓库若在根 `.gitignore` 忽略 `.wf/`，plan 文档不会进入检查点历史，违反 AC-5 | `ScanConfig` 新增 `force_include_prefixes`，扫描时对追踪区跳过工作区 `.gitignore`（仍受自定义忽略与硬编码忽略约束） |
| 5 | `checkpoint.ignore` / `tracked` 覆盖没有单测，节点作用域变量解析没有单测 | 回归风险 | 新增扫描器与变量严格解析单测，并保留目录策略作用域断言 |

## 2. 细化设计

### 2.1 执行变量注入（顶层变量 + `input`）

**契约**：不修改 `WorkflowExecutionOptions` 结构，避免影响大量调用点。API host 的 `WorkflowHost::coordinator` 通过 `with_entity_arc` 复用 API 侧 `WorkflowExecutionEntity`，`WorkflowHost::executor_context` 会把 `entity.variables()` 完整复制进 `ExecutorContext.variables`。因此执行前向实体写入变量即可被节点上下文、脚本模板、`USER_INTERACTION` 提示词和路由表达式读取。

**实现**：
- `resolve_bindings` 返回 `ResolvedBindings { scope, variables: BTreeMap<String, Value> }`；每个命名策略绑定产出 `{path_variable} -> 文档相对路径`、`{session_dir_variable} -> 会话状态目录相对路径`。
- `lifecycle::resolve_options` 在解析成功后遍历 `ResolvedBindings.variables` 调用 `entity.set_variable(name, value)`。
- 同一处把最终 `merged.input` 写入 `entity.set_variable("input", input)`，修复 API 执行路径缺失 `input` 变量的问题；`${input.requirement}` 等输入引用继续可用。
- 模板同步：脚本模板、审批门 prompt、planner `input_template` 中 plan 路径改用 `${plan_path}` / `${plan_session_dir}`；`${input.requirement}` 保留。`plan.workflows.example.json` 声明 `plan_path`、`plan_session_dir` 两个可选字符串变量。

**兼容性**：绑定变量仍在执行前写入 `input` JSON，沿用原有 `resolve_bindings` 行为与输入校验时机；新增顶层变量只增加可引用面，不改变输入契约。断点恢复时实体变量随检查点快照保存，恢复后仍可解析同名变量。

### 2.2 节点级 `file_scope` 与严格插值

**问题**：节点 `file_scope` 在路由阶段直接从节点原始 JSON 反序列化，路径是字面量，无法引用按会话解析出的 `${plan_path}` / `${plan_session_dir}`；并且未解析占位符若作为路径通过词法校验，会静默指向错误路径，因此必须失败关闭（strict）。

**实现**：
- `VariableResolver` 新增 `resolve_strict(&Value, &VariableStore, Option<&SystemContext>) -> Result<Value, String>`：递归处理对象/数组/字符串，字符串走既有 `resolve_str_strict`，未闭合占位符、空占位符、缺失变量都返回错误。
- `coordinator/workflow/routing.rs` 在解析节点 `file_scope` 前调用 `resolve_strict`，失败映射为 `WorkflowError::ConfigError { field: "file_scope" }`；再进行原 `ExecutionFileScope` 反序列化与父作用域子集校验（沿用既有 `check_child_scope_subset`，节点只能收窄不能越界扩权）。

**模板中的节点作用域**：
- `planner`（AGENT_LOOP）：`write_prefixes = ["${plan_path}"]`、`checkpoint_prefixes = ["${plan_path}"]`、`untracked_write_prefixes = []`。执行级 scope 仍给脚本状态目录写权限，但 planner 节点显式清空未跟踪写，使 agent 工具只能改 plan 文档本身。
- `prepare` / `finalize`：显式空写前缀/空检查点/空未跟踪写，只读继承父作用域、工作目录继承根，不产生文件写入。
- `snapshot`：写 `${plan_session_dir}/baseline.md`，检查点空（状态目录不进历史），未跟踪写同文件。
- `collect_revision`：写 `${plan_session_dir}/review.diff`，同上。
- 全部脚本节点 `sandbox.mode` 从 `Disabled` 改为 `Strict`，移除绕过沙箱的配置；保留 `working_directory: "."` 让相对路径仍以工作区根解析。实际沙箱路径策略由执行作用域叠加生成。

### 2.3 `checkpoint.ignore` 接入扫描

**契约扩展**（`wf-types::config::file_scope`）：
- `ExecutionFileScope.checkpoint_ignore_patterns: Option<Vec<String>>`（serde 可选）；
- 对应的 `ResolvedFileScope.checkpoint_ignore_patterns: Vec<String>`；
- 实现 merge（各层拼接去重语义由上层处理，当前直接扩展）、expand（继承 global default，缺省空）、`resolve_execution_scope_checked` 的父作用域回填。

**策略合成**（`wf-api::workflow::directory_policy`）：
- `ResolvedDirectoryBinding` 新增 `checkpoint_ignore_patterns`；`policy_checkpoint_ignore_patterns(root_relative, policy)` 把每条区根相对模式转为工作区相对：`<root>/<pattern 去掉前导 />`，如根 `.wf/plan` + `.state/**` 得到 `.wf/plan/.state/**`。忽略空串并去重。
- `synthesize_scope` 汇总所有绑定模式到 `scope.checkpoint_ignore_patterns`；built-in `plan` 策略自动带上 `.wf/plan/.state/**`。

**检查点管理器消费**：
- `FileCheckpointManager::with_directory_policy_checkpoint_rules(ignore_patterns, force_include_prefixes)` 克隆管理器（共享存储、会话注册表、pending batch 等 `Arc` 状态），向 `policy.scan_config.custom_ignore_patterns` 追加模式，并追加去重后的强制纳入前缀。
- `lifecycle::effective_checkpoint_manager(ctx, entity, options)` 读取 `options.file_scope` 的两项字段，存在时返回带规则克隆；`run_workflow`、`resume` 均在创建执行上下文/挂载检查点前调用。单次执行扫描、捕获、恢复、撤销均复用该管理器策略，不污染其他执行或全局管理器。
- 自定义模式并入 `ScanConfig.custom_ignore_patterns` 后，既影响 `WorkspaceScanner` 的 `self.matcher`（for one-off 判定），也在 `scan_with_baseline` 加入搜索栈，作用于捕获、脚本 diff、watcher 初始化等所有扫描入口。

### 2.4 `tracked` 覆盖工作区 `.gitignore`

**契约扩展**：
- `ExecutionFileScope.checkpoint_force_include_prefixes: Option<Vec<String>>` 与 `ResolvedFileScope.checkpoint_force_include_prefixes: Vec<String>`，merge/expand/父子回填与上一字段一致。
- `synthesize_scope` 把每条绑定的 `checkpoint_paths`（工作区相对路径，命名策略下为文档路径、无命名策略下为策略根）写入该字段。

**扫描器消费**（`checkpoint-file::scan`）：
- `ScanConfig` 新增 `force_include_prefixes: Vec<String>`。
- 判定顺序：硬编码忽略始终优先 → 自定义策略模式（`self.matcher`）始终优先 → 仅当路径不被强制纳入时，才使用收集自工作区 `.gitignore` 的 `git_search` 判定。
- `path_force_included(relative, prefixes)` 支持三类匹配：路径等于前缀、路径在前缀内部、路径是前缀的祖先目录（祖先放行以确保 `.wf` 即使被 `.gitignore` 整体排除也能被遍历到 `.wf/plan`）。
- `apply_user_ignores`（用户仓库 `git check-ignore` 委托）也跳过强制纳入路径，避免用户 repos 视图把追踪区文件过滤掉。
- `restore`、`undo`、`sync`、`git_read`、`capture`、`watcher` 等构造 `ScanConfig` 的路径均透传管理器 `scan_config.force_include_prefixes`，保证捕获与恢复判定一致；配置加载构建默认空前缀。

### 2.5 作用域字段传播

`ExecutionFileScope` / `ResolvedFileScope` 新字段加入后，所有既有字面量与转换点补齐字段：
- 结构默认值/测试字面量默认 `None` / `Vec::new()`；
- `resolve_execution_scope_checked` 的 parent 还原、`expand_file_scope`、`merge_file_scope`、`wf-config` 包装函数与投影/会话结构透传；
- 不改变已有字段语义，未声明目录策略的任务两项为空，行为与之前完全一致。

## 3. 涉及文件

| 模块 | 文件 | 改动 |
|------|------|------|
| 契约 | `crates/foundation/wf-types/src/config/file_scope.rs` | 两个作用域新增检查点忽略/强制纳入字段，merge/expand/校验透传 |
| 契约测试辅助 | `crates/foundation/wf-types/src/config/workspace_directories.rs` | scope 片段保留新字段，测试字面量补齐 |
| 策略解析 | `crates/app/wf-api/src/workflow/directory_policy.rs` | 生成 workspace-relative ignore、force-include；返回顶层变量；单测断言 |
| 生命周期 | `crates/app/wf-api/src/workflow/workflow_execution/lifecycle.rs` | 注入实体变量/input；执行检查点规则克隆；resume/execute 传 options |
| 模板 | `config-examples/resources/plan.workflows.example.json` | 顶层变量声明与引用；节点 `file_scope`；严格沙箱 |
| 变量解析 | `crates/engine/wf-workflow/src/variable.rs` | `VariableResolver::resolve_strict` 与单测 |
| 路由 | `crates/engine/wf-workflow/src/coordinator/workflow/routing.rs` | 节点 `file_scope` 严格插值 |
| 扫描器 | `crates/infra/checkpoint/checkpoint-file/src/scan.rs` | `force_include_prefixes`；自定义模式优先；用户 ignores 豁免；单测 |
| 管理器 | `crates/infra/checkpoint/checkpoint-file/src/file/manager.rs` | `with_directory_policy_checkpoint_rules` 克隆叠层 |
| 扫描配置构造点 | `git_read.rs` / `git_write.rs` / `capture.rs` / `restore.rs` / `sync.rs` / `undo.rs` / `watcher.rs` / `manager/lifecycle.rs` | 透传 `force_include_prefixes` |

## 4. 验收与测试

- `cargo check --workspace --all-targets`：通过（0 error）。
- `cargo test -p checkpoint-file --lib scan::tests`：覆盖新增「强制纳入覆盖 `.gitignore`、仍遵守自定义忽略、非追踪区保持排除」。
- `cargo test -p wf-workflow --lib variable::tests`：覆盖 `resolve_strict` 结构化遍历与缺失变量失败。
- `cargo test -p wf-api --lib workflow::directory_policy`：覆盖作用域合成新增字段与设计变量。
- 模板 JSON 通过 `json.load` 解析校验。

## 5. 仍保留的边界

1. `checkpoint.ignore` 当前直接映射为 gitignore 模式，未做否定模式（`!`）反转语义的专门解析；需要复杂否定时应在策略校验层扩展。
2. `force_include` 只覆盖工作区 `.gitignore`；`.git/info/exclude`、全局 gitignore 由用户仓库 `check-ignore` 委托路径处理，本实现对该委托结果同样豁免追踪区，但不改变其他路径的委托语义。
3. 脚本节点 `sandbox.mode = Strict` 依赖运行时 shell 策略默认允许集合；模板示例与真实模型/profile 的端到端跑通仍需集成环境验证。
4. 快照/修订脚本仍假定环境提供 `mkdir`、`cp`、`diff`、`cat`、`printf`（POSIX shell），Windows 环境需替换为对应脚本或 Python 脚本节点。