# 远端工具 MCP 集成设计

> 日期：2026-12-07
> 基线：`wf-agent` 主干（`wf-integration::remote_tool` 短进程 `CLI` 已落地，`wf-tools/mcp` 通用发现已落地），`ssh-wrapper` 已交付 `mcp-serve` 双传输（`stdio` 与回环 `streamable-http`，`readonly/full` 画像）。
> 范围：只改原模块，不建替代模块；不做旧数据兼容；开发期版本号不变。方案只用自然语言描述，不贴完整代码。

## 1. 结论摘要

短进程 `CLI` 保持默认路径，`MCP` 作为可选后端增补而非替换。新增统一抽象只做传输选择、策略收敛与信封编解码三件事，执行语义仍归 `wf-tools::predefined::remote_tool`，通用第三方发现仍走 `wf-tools/mcp` 原路径。内化后的外部集成以原生工具封装与代码内部调用为使用方式，不走 `mcp_{server}__{tool}` 发现路径。

## 2. 现状与缺口

`wf-integration::remote_tool` 每次调用起一个短进程执行 `tool run --conn --args-stdin --json`，参数经标准输入，超时加宽限，失败严格区分调用链失败与工具失败。`ssh-wrapper` 侧 `daemon` 已复用连接池，短进程开销占比小，隔离性最优。

`ssh-wrapper mcp-serve` 与本仓 `McpConnectionManager/RmcpClient` 已各自就绪，但中间缺一块：通用 `MCP` 注册产出的是 `mcp_{server}__{tool}` 与 `ToolRiskLevel::Mcp`，丢失显式 `remote_*` 命名连续性、按后端风险的审批分级、连接白名单、代理根约束与远端来源标记。若直接挂载通用路径，模型看到新工具名，审批与审计全部降级。

`daemon` 与服务形态在客户端视角只是传输不同：前者是服务端内部池化细节，后者是部署形态差异。客户端只需统一面对 `stdio` 命令、托管 `sidecar` 的回环 `HTTP`、外部署 `URL` 三种传输，不应为每种形态各写一套胶水。

## 3. 目标与非目标

目标：`CLI` 与 `MCP` 双后端同语义，配置一处切换；`stdio` 首行，外部署 `HTTP` 次之，托管 `HTTP` 复用 `sidecar`；风险、连接、白名单、代理、审计在两种后端下一致；新增抽象可被下一个 `daemon` 或服务形态复用。

非目标：不替换短进程默认路径；不自造新的 `IPC` 协议；不把通用第三方 `MCP` 发现改成内化路径；不在本轮实现持久会话与远端索引；不改现有本地工具语义。

## 4. 与现有 `MCP` 注册的关系

两者共享传输层（`McpServerConfig/RmcpClient/ConnectionManager`），在注册与执行层分叉。通用发现面向任意第三方， late 绑定，命名空间隔离，泛透传执行。统一抽象面向第一方集成，把 `MCP` 工具内化为原生工具：枚举时复用发现，注册时产出 `remote_*` 与同名代理，执行时走原生 `Stateless` 通道与既有错误映射。通用注册的 `sanitize/max_tools/hot_tools/use_mcp/McpExecutor` 不被内化路径复用；内化路径的 `remote_marker/allowlist/proxy_root` 也不污染通用路径。

## 5. 职责划分

`wf-integration::remote_tool::mcp` 拥有纯类型与纯编解码：传输枚举、画像枚举、服务端配置、注解到风险的映射、文本信封到标准结果的解码、连接拆分与默认注入校验。不依赖 `rmcp`，不认识 `ToolRegistry`，可单元测试。

`wf-tools/mcp::internalize` 拥有通用内化策略：按服务器的允许表过滤、注解到 `ToolRiskLevel` 的映射、原生 `Tool` 的 `id` 规则。只做无传输的形状转换，供各集成复用。

`wf-tools::predefined::remote_tool::mcp_backend` 拥有传输绑定：用既有 `McpConnectionManager` 实现与 `SshWrapperClient` 同签名的列清单与跑单次，调用前做连接默认注入与白名单拒绝，调用后复用既有成功包投影与错误分类注册显式工具。执行语义零分叉。

`wf-tools/mcp` 现有连接、注册、执行保持不变，只为 `McpToolInfo` 补齐注解透传，使风险映射有据可依。

`wf-runtime/bootstrap` 新增按配置二选一的装配：`mcp` 未启用走短进程老路径，启用则建专用 `McpConnectionManager` 连接后走内化注册，不复用通用管理器的 `mcp_*` 注册，避免双重曝光。`wf-config` 在 `[remote_tool.mcp]` 子段表达传输与画像，连接策略仍归父段。

## 6. 使用方式

内化后一律是工具封装与代码内部使用。模型调用 `remote_exec` 或被代理的 `read_file`，与 `CLI` 后端无感切换；`agent` 循环、审批、检查点、审计看到原生 `Stateless` 工具与 `remote` 来源标记。`MCP` 发现路径（`connected/discover/refresh/list-changed`）只在适配器内部用于启动枚举与后台刷新，不向注册表暴露。第三方服务继续用 `use_mcp` 与 `mcp_*` 发现路径。

选择规则：需白名单、路径根、风险保真、稳定 `id`、代理影子时内化；仅透传多变工具且无域策略时走通用发现。`ssh-wrapper` 属前者。

## 7. 传输方案

`stdio` 最简：命令为可执行文件加 `mcp-serve --transport stdio --config --profile --allow-tools`，由 `TokioChildProcess` 托管，无端口管理，生命周期沿用 `lazy/eager`。

外部署 `HTTP`：`url` 指向已部署 `/mcp`，走现有 `StreamableHttp` 客户端。

托管 `HTTP`：调用方先经 `transport::start_sidecar` 拿到回环地址，再按外部署 `URL` 注册，本轮配置预留 `url` 字段承载该地址，不新增监管实现。

`ssh-wrapper` 默认画像为只读，写与代理场景必须显式配 `full`，否则写工具静默缺席。每个调用仍需显式连接名，适配器在发送前注入父段默认连接并做白名单拒绝，不依赖服务端兜底。

## 8. 信封编解码

服务端成功与失败统一为单文本块内嵌 `JSON`，成功载荷为完整工具结果，失败分两种：完整工具结果的 `isError` 与策略拒绝的精简错误对象。适配器优先按完整结果解码，其次按精简错误对象映射为同形失败结果，最后将不可解文本收敛为协议失败。解码后复用既有传输形与策略形划分与重试分类。`inputSchema` 中的 `connection` 在 `MCP` 路径必须保留并随调用透传，与 `CLI` 路径剥离为 `--conn` 的行为相反，由适配器内部收敛。

## 9. 配置与装配

`tools.toml` 在 `[remote_tool]` 下增 `[remote_tool.mcp]` 子段表达启用、传输、画像、允许表、服务名与地址；父段的二进制、配置文件、超时、白名单、代理根保持唯一真相源。校验沿用失败关闭：画像未知收敛只读，地址在 `HTTP` 下必填，`stdio` 下忽略。部署模板由源配置经同步脚本生成，不手改产物。

装配保持显式先行、代理覆盖随后、快照失败仅告警的顺序；刷新复用通知泵的增量路径，间隔刷新作为兜底。指标与日志追加传输维度，区分引擎超时、看门狗超时与远端报告超时。

## 10. 分阶段交付

第一阶段：纯编解码与配置、注解透传、内化策略、显式模式 `MCP` 后端与装配二选一，`stdio` 可用。

第二阶段：代理模式 `MCP` 对等、托管 `HTTP` 就绪分支、大输出落盘回拉统一。

第三阶段：度量复核是否常驻化；仍以短进程为默认，不做静默迁移。

## 11. 校验

单元覆盖连接拒绝、画像交集、风险映射、信封三形态解码、注册命名；契约沿用桩模式覆盖最小信封与不可解输出；活体沿用忽略测试，需外部后端环境变量才运行，覆盖显式跨连接与代理读写往返。
