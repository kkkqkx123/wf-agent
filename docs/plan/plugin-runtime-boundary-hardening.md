# 插件运行时边界加固与契约对齐方案

## 背景

对 `wf-agent` 插件系统（`crates/infra/wf-plugin`、`crates/foundation/wf-plugin-sdk`、`crates/app/wf-runtime/src/plugin_bridge`）的走查发现四类需要立即收敛的问题：

- 权限声明只覆盖少数能力，工具、LLM 编解码、认证、图像生成、CLI 声明式贡献等注册路径没有按贡献类型门控；脚本/组件 guest 声明的 REST 工具绕过清单工具的 `network` 权限校验，宿主代发 HTTP 的通道因此缺少准入约束。
- 三个后端的单次调用执行模型不一致：原生异步处理器在 async 线程上直接同步调用 FFI，没有线程隔离和超时；Lua 同步钩子在 current-thread 运行时调用 `block_in_place` 会 panic；停用/卸载钩子没有被 `PluginGuard` 覆盖。
- 契约存在漂移风险：`HandlerKind` 已定义但宿主分发仍使用字面量；WIT 世界文件放在宿主 crate 且在宿主、示例、脚手架模板中有五份人工副本；文档与模块归属不一致。
- 后端能力矩阵（Native 32 个注册位、Lua 约 10 类、Wasm 约 9 类）和纯数据贡献只在 Native 可用的问题需要明确后续方向。

## 决策点与最终决策

| 决策点 | 最终决策 |
|---|---|
| 权限门槛落在哪一层 | 统一落在 `ContributionRegistrar` 的 `RegistrarGuard` 实现中，三个后端共用；后端与桥接层不重复写检查。 |
| 各贡献类型的权限映射 | `tool-type`/`tool` → `tool`；`tool-description` → `tool_description`；`llm-provider`（codec）/`llm-provider-definition` → `llm_codec` 或粗粒度 `llm`（provider definition 带 `auth` 时也接受 `llm_auth`，与清单同步规则一致）；`llm-auth` → `llm_auth`；`llm-images` → `llm_images`；`text-analyzer`/`vector-encoding` → `vector_encoding`；`cli-command`/`completion-provider`/`setting-field`/`tool-summary`/`markdown-transformer`/`ui-slot` → `cli_ui`；`integration-backend` → `integration`；`workspace-directory` → `filesystem`；middleware 继续按阶段要求 `llm`/`tool`。`node-type`、`event-handler`、`workflow`、`prompt`、`fragment`、`agent-template`、`node-template`、`trigger`、检索扩展其余五项不设权限（现有权限枚举中没有对应语义，不新造权限）。`hook-handler` 继续由桥接层按清单 `hooks` 表映射后的 hook 类型校验。 |
| 无权限 kind 是否豁免 | 是。只对权限枚举已明确定义的能力门控，避免发明新权限语义破坏清单兼容性。 |
| guest 声明工具与清单工具校验是否统一 | 是。抽出共享的 `validate_declared_tool(plugin_id, permissions, tool)`，清单工具与 Lua/Wasm guest 声明工具走同一函数；REST 工具必须声明 `network` 且校验 `base_url`、超时与重试上限。 |
| 原生异步处理器执行模型 | `node`/`tool`/`event`/`middleware` 四类异步分发把 FFI 调用放入 `tokio::task::spawn_blocking`，并按引擎 `guard_timeout_ms` 设置单次调用超时；超时返回 `PluginError::Timeout`，超时后的阻塞线程无法被强杀，按既有“受信第一方插件”定位接受其自然结束。 |
| 原生同步 trait（codec/auth/retrieval/hook） | 不改 SDK trait 签名，保持同步调用；本轮只保证异步处理器不占用 async worker。 |
| `guard_timeout_ms = 0` 的语义 | 保留“关闭超时”语义，但异步原生分发仍然经过阻塞线程池，不退回 async 线程直接调用。 |
| Lua 同步钩子运行时适配 | 仅在 tokio 多线程运行时使用 `block_in_place + block_on(spawn_blocking)`；current-thread 运行时或无运行时直接同步执行，不再可能因 `block_in_place` panic。Lua 异步处理器维持 `spawn_blocking`。Lua 与 Wasm 的同步编解码/认证包装共用同一判断，Wasm 在 current-thread 运行时下改用独立线程上的临时 current-thread 运行时执行，避免阻塞调用方 reactor。 |
| 停用/卸载是否过守卫 | 是。`on_deactivate` 与 `on_unload` 均通过 `PluginGuard` 执行，失败（含超时/panic）仍按现有语义记录告警并汇入停用失败列表。 |
| WIT 规范文件归属 | 唯一规范副本放到 `crates/foundation/wf-plugin-sdk/wit/plugin.wit`；宿主组件绑定直接引用 SDK 路径，删除 `crates/infra/wf-plugin/wit/` 下的宿主副本；示例与脚手架模板保留本地副本供外部工具链使用，由新增集成测试逐字节比对，漂移即测试失败。 |
| 分发类型字符串单一来源 | 宿主的 Native、Wasm Core、Wasm Component 分发调用统一改用 `wf_plugin_sdk::HandlerKind` 常量，不再写 `"node"`、`"mw"`、`"llm-codec"` 等字面量。 |
| 能力矩阵与纯数据声明式贡献扩展 | 本轮不新增 WIT world 字段、不追加原生 ABI 注册位、不新增清单字段；因为三者都要求同步更新 Go/Python 绑定、C 头文件、Schema 快照与全部清单字面量，属于跨语言契约变更，单独作为下一轮版本化提案处理。本轮在文档中明确能力矩阵与推荐路径（纯数据贡献优先清单内联或原生），并先完成权限、执行模型与漂移治理。 |
| 测试与验证方式 | 更新受影响的单元/桥接测试，使其按清单权限开启注册会话；新增权限拒绝、guest REST 工具校验、Lua current-thread 钩子、原生超时、WIT 副本一致性测试；以 `cargo test -p wf-plugin --all-features`、`cargo test -p wf-plugin-sdk --all-features`、`cargo check -p wf-runtime` 验证。 |

## 实施任务

### 任务一：统一权限门控与声明式工具校验

1. 在 `crates/infra/wf-plugin/src/contributions/manager/registrar.rs` 增加 `RegistrarGuard` 权限辅助方法（单权限、任一权限、错误文案包含权限名与贡献类型）。
2. 按映射表为各 `register_*` 增加门控；已有 middleware/integration/workspace 检查改为复用辅助方法，保持错误文案语义。
3. 在 `crates/infra/wf-plugin/src/manifest.rs` 抽出 `validate_declared_tool`，清单工具与 Lua/Wasm guest 工具共用。
4. 更新 Wasm 共享注册函数与 Lua 注册路径传入插件 id 与权限列表；更新示例/模板清单补齐 `tool` 权限。
5. 更新既有测试会话权限并新增拒绝用例。

### 任务二：统一执行隔离与守卫覆盖

1. `native/plugin.rs`：`NativePlugin` 保存分发超时，`RegistrarWithDispatch` 与四类异步处理器携带插件 id 与超时；新增 `dispatch_call_async` 使用 `spawn_blocking` 与 `tokio::time::timeout`。
2. `native/loader.rs` 与 `engine/loader.rs`：引擎加载原生插件时传入 `guard_timeout_ms`。
3. `lua/handlers.rs`、`lua/codec.rs`、`lua/bridge.rs`、`wasm/shared.rs` 及两份 Wasm codec：按 tokio 运行时类型选择执行路径，消除 current-thread 下 `block_in_place` panic。
4. `engine/lifecycle.rs`：`on_deactivate`/`on_unload` 经 `PluginGuard` 执行。

### 任务三：契约漂移治理

1. 将 WIT 规范副本迁移到 `crates/foundation/wf-plugin-sdk/wit/plugin.wit`，更新宿主 `bindgen!` 路径、测试 include、SDK 注释与作者指南。
2. 同步示例与模板中的 WIT 副本并新增 `crates/infra/wf-plugin/tests/wit_sync.rs` 一致性测试。
3. 在 `native/plugin.rs`、`wasm/plugin/handlers.rs`、`wasm/plugin/codec.rs`、`wasm/component/handlers.rs`、`wasm/component/codec.rs` 中改用 `HandlerKind` 常量。

### 任务四：文档与清单对齐

1. 更新 `crates/infra/wf-plugin/README.md`、`docs/infra/plugin/architecture.md`、`docs/foundation/wasm-guest-guide.md` 中 WIT 位置、权限门控与后端能力矩阵说明。
2. 更新示例/模板清单中的权限声明，使所有声明式工具插件显式声明 `tool`。

## 明确不做

- 不新增贡献类型、不修改 `wf:plugin@1.0.0` 世界版本、不追加 `ContributionRegistrarC` 回调位、不新增清单字段。
- 不改动 `PluginManifest` 既有字段语义与权限枚举。
- 不引入进程级 worker 或新的插件运行时。
- 不改变 Lua 状态重建算法与 Wasm 实例池默认关闭策略。

## 验证

- `cargo test -p wf-plugin-sdk --all-features`
- `cargo test -p wf-plugin --all-features`
- `cargo check -p wf-runtime`
- `cargo clippy -p wf-plugin -p wf-plugin-sdk --all-targets --all-features`（至少保证无新增编译错误）
- 最后在仓库根目录以 `git diff` 生成 patch 文件。
