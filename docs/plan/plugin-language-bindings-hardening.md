# 插件语言绑定对齐与补齐方案

> 范围：`wf-plugin` 插件契约层的五种语言面——Rust 原生 SDK（`wf-plugin-sdk`）、C 原生 ABI 头文件（`c-api/wf_plugin.h`）、Lua 脚本接口、Wasm 核心模块导出契约、Wasm 组件 WIT 世界及其 Go/Python 示例。
> 依据：`docs/plan` 之前的走查结论（四处契约漂移、若干功能缺口与工程化缺口）。本方案按“先修错、再补能力、后补工程化”分三批落地，每批可独立提交与验证。

## 现状与问题

- 能力上限由宿主 `ContributionRegistrar` 的 32 个注册位决定；原生 ABI（Rust 与 C 镜像）原有 30 个注册位、本方案追加到 32 个，Lua 覆盖 7 类行为分发，Wasm 两条路径覆盖 6 类行为分发。清单内联层对所有后端语言一致可用。
- 契约漂移四处：C 头文件多出宿主不存在的 `register_compaction_advisor`，使 `register_text_analyzer` 之后的回调整体错位；Rust 版 `wasm-echo` 示例缺必需的 `wf_supported_abi_versions` 导出；Go 示例提交的生成绑定与 WIT 副本停在旧版 5 字段声明；Python 示例的 `Declaration` 也只填 5 个字段。
- 功能缺口：Lua 声明式工具与工具描述只读少数字段；Wasm 分发载荷拿不到插件配置且默认无状态持久；Rust SDK 分发为字符串弱类型；`ui_slot` 与 `workspace_directory` 没有原生编程入口；Lua 超时重建解释器后丢失 `on_load` 缓存的配置；Lua 与 C 没有作者文档。
- 工程化缺口：没有按语言生成最小工程的脚手架；没有清单 Schema；CI 门禁不构建也不装载任何语言示例，漂移因此长期未被发现。

## 目标与边界

- 目标：五种语言面回到同一份可验证的契约；补齐高频功能缺口；提供脚手架、Schema 与门禁防止再次漂移；为 Lua 与 C 补作者文档。
- 本方案采用的明确决策：
  - 压缩引擎不通过插件 ABI 开放。`CompactionEngine` 是引擎层的异步 trait，携带切片与进度回调，基础设施层的插件契约无法在不引入反向依赖的前提下表达；C 头里的遗留槽位直接删除，`compaction` 权限只保留同步钩子压缩信号的门控语义，并在权限注释与规范文档中写明。
  - 图像生成保持原生专属。Lua 与 Wasm 沙箱没有网络能力，测试桩价值有限；删除文档中“脚本/组件后端可承载确定性测试桩”的表述，明确 `llm-images` 仅原生。
  - 不新增进程级 worker 协议，不引入第二套插件体系。
  - 插件协议版本仍锁定为一，不写向后兼容分支；新增结构体字段一律尾插或配套更新全部语言面。

## 第一批：契约漂移修复

### C 头文件移除幽灵槽位

删除 `wf_plugin.h` 中 `register_compaction_advisor` 一行，使头文件回调表与 `native.rs` 的结构体和宿主的 `ContributionRegistrarC` 一致。

### 头文件镜像校验升级为逐字段校验

在 `native.rs` 用宏同时生成 `ContributionRegistrarC` 结构体与按结构体顺序排列的回调名常量，避免两处手写字段名。SDK 的镜像单测改为：截取头文件结构体块，按行提取回调名，断言回调个数与顺序同常量完全一致，既拦缺失也拦多余。后续向结构体尾插回调时单测自动覆盖。

### 补全 wasm-echo 的 ABI 握手导出

`wasm-echo` 增加 `wf_supported_abi_versions` 导出，返回指向静态版本数组的打包指针与长度，主版本为一，与访客指南要求及宿主加载前的强制握手一致。

### 同步 Go 与 Python 示例

- Go 示例把 `wit/plugin.wit` 副本与规范世界同步（含 `llm-auths`、`tools`、`tool-descriptions`、`integration-backends`），按 WIT 顺序重写生成绑定中 `Declaration` 的字段与 JSON 标签，主程序补齐空列表；`Makefile` 的 `deps` 继续以该副本为准。
- Python 示例的 `Declaration` 构造补齐缺失的四个字段。

### 绑定一致性检查脚本

新增 `tools/ci/check-plugin-bindings.py`，只依赖 Python 标准库，检查四项：WIT 声明的字段序列、Go 绑定结构体标签序列、Python 示例构造参数、C 头回调名与 Rust 常量的顺序和个数；另检查 `wasm-echo` 导出符号。脚本接入 `tools/ci/check.sh`。

## 第二批：功能补齐

### Lua 声明式工具与描述全字段透传

Lua 注册解析改为把工具/描述表整体走 JSON 桥转换后按 `Tool` 与 `ToolDescriptionData` 反序列化；缺省时补默认值以保持旧脚本可用——工具缺 `name` 用 `id`、缺 `tool_type` 用 `stateless`；描述缺 `type` 用 `tool`、缺 `description` 用空串、缺 `parameters` 用空列表。解析失败带索引报错，与原集成后端处理一致。参数 schema、元数据、超时、严格模式等字段不再被丢弃。

### 运行时配置下发到工具与事件分发

- SDK 的 `PluginToolContext` 与 `PluginEventData` 增加 `config` 字段并带 serde 默认值，宿主侧构造点统一填 `null`。
- 各后端插件实例保存最近一次运行时配置：原生插件、Lua 插件、Wasm 核心插件与组件插件都在 `on_load`、`on_activate`、`on_config_change` 时更新。
- 各后端的工具与事件适配器在序列化前用实例保存的配置覆盖上下文字段；Lua 处理器在上下文表中直接给出 `config`。中间件载荷是链式上下文不加字段；模型编解码与认证的载荷自带 `profile` 等配置面，保持不变。这些边界写入访客指南。

### Lua 状态重建重绑注册键并重放 on_load

Lua 的 `RegistryKey` 绑定在单个解释器实例上，直接替换状态会让已注册处理器在分发时报注册键不匹配；因此重建必须同时处理回调句柄与配置：

- 处理器与编解码/认证适配器持有共享可替换句柄（互斥锁保护注册键），每次调用按句柄解析当前状态里的函数或表，不在适配器里缓存裸键。
- `LuaPlugin` 记录每个已注册回调的绑定标识（类型加名称，中间件为阶段加优先级）到共享句柄的映射。
- 超时或内存超限触发重建时，先在新解释器上重新求值脚本并重新执行 `register_contributions()`，按绑定标识把新注册键写入旧共享句柄，再以最近一次配置（插件 id 与配置）在 hooks 保护下重放 `on_load`，最后替换解释器状态；`on_config_change` 触发重建时同样以最新配置重放。
- 新脚本不再声明某个已注册回调或重新收集失败时，重建整体中止并记错误日志，旧状态继续服务已注册处理器，避免出现半失效状态。

### Rust SDK 分发类型常量

新增 `handler_kind` 模块，导出十五个 `handler_type` 常量以及一个可双向转换的枚举，覆盖原生分发使用的全部类型；与 `PluginToolContext`/`PluginEventData` 的新字段一起从 SDK 根导出。

### 原生 ABI 追加 UI 槽位与持久目录注册位

- `NativeRegistrar` 增加 `register_ui_slot` 与 `register_workspace_directory`，记录对应 kind；转发分支映射到宿主回调。
- 宿主的 `ContributionRegistrarC` 尾部追加两个回调字段并实现 FFI 函数；UI 槽位按 `PluginSlotContribution` 反序列化，目录策略按 JSON 原样转交注册器。
- C 头文件尾部追加同名回调；头文件镜像单测自动覆盖新字段。
- 更新 SDK 单测，覆盖新注册方法的记录与转发。

### 文档与语义澄清

- 规范文档的贡献矩阵与文字说明同步：压缩引擎仅宿主进程内注册，图像生成仅原生。
- 权限枚举的注释改为只描述同步钩子门控，不再提及注册压缩引擎。
- 新增 Lua 插件作者指南：脚本结构、生命周期、可注册贡献表、消息形状、限额与沙箱边界、状态重建语义。
- 新增 C ABI 指南：九个导出符号、回调表逐项载荷形状、两段式与返回码、生命周期与线程边界。
- 更新 Wasm 访客指南：握手导出要求、分发载荷中的配置字段、配置持久化与会话池的关系。

## 第三批：工程化

### 多语言脚手架

新增 `tools/plugin-scaffold/scaffold.sh` 与六套模板（`rust-native`、`c-native`、`lua`、`wasm-rust`、`wasm-go`、`wasm-python`），模板源目录在 `tools/plugin-scaffold/templates/`。脚本用法为 `scaffold.sh <kind> <output-dir> [plugin-id]`：插件 id 缺省取输出目录名并规范为 kebab-case，脚本把 `{{PLUGIN_ID}}`、`{{SNAKE_ID}}`、`{{SDK_PATH}}`（相对输出目录指向本仓库 SDK，含 C 头文件路径）替换进模板全部文本文件。Rust 原生模板可直接 `cargo check`，C 原生模板可直接 `make`，Wasm 核心模板可直接以 `wasm32-unknown-unknown` 目标构建。

### 清单 JSON Schema

`wf-plugin-sdk` 以可选依赖引入 `schemars` 并新增 `schema` feature，为 `PluginManifest` 及其清单可达的嵌套类型（权限、提供方定义、发现枚举、Wasm 与 Lua 配置、界面与集成后端贡献类型）条件派生 `JsonSchema`，默认构建不增加依赖。新增示例 `export_schema` 把 Schema 打印到标准输出，提交生成的 `crates/foundation/wf-plugin-sdk/schema/plugin-manifest.schema.json`，并在 `schema` feature 开启时运行快照单测，Schema 与代码不同步时单测失败。

### 门禁与验证

- `tools/ci/check-plugin-bindings.py` 纳入 `check.sh`。
- 新增 `tools/ci/check-plugin-examples.sh`：用 `cc` 编译 C 示例（含 `-Werror`）；在 wasm 目标可用时离线构建 `wasm-echo` 并装配临时夹具，用真实宿主路径的 `wasm-verify` 完成加载、注册与分发验证；对 Python 示例做语法检查；对 Go 示例做 `gofmt` 检查；缺失的可选工具链按跳过处理。脚本接入 `check.sh`。
- 本地验收：`cargo test -p wf-plugin-sdk`（含 `--features schema` 快照）、`cargo test -p wf-plugin --all-features`、`cargo check -p wf-runtime`、上述两个脚本、脚手架六种语言的生成检查（Rust 原生与 Wasm 核心模板实际编译、C 模板实际编译、其余生成后无残留占位符）。

## 暂缓项

- 版本化入口的多语言样例：等 `versioned_entry_points` 有实际消费场景后再补双版本样例。
- 进程级 worker 协议与清单升级入口：按总计划在确有多语言进程级插件需求时再启动。
