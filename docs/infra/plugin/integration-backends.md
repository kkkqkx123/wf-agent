# 外部集成后端（integration-backend）

本文说明插件如何声明一个共享的外部能力（一个子进程或一个端点），并把该能力下的一组工具按统一前缀暴露给模型。实现以代码为准：契约见 `wf-plugin-sdk/src/contributions.rs` 的 `PluginIntegrationBackend`，宿主注册见 `wf-plugin/src/contributions/manager/`，桥接校验见 `wf-runtime/src/plugin_bridge/integration.rs`，可复用的传输与命名 helpers 见 `wf-integration` 的 `transport`、`component` 与 `remote_tool::types`。

## 贡献一览

| 贡献 | 贡献标识 | 消费点 | 未配置 | 未知类型 | 执行失败 | 非法输出 |
|---|---|---|---|---|---|---|
| 外部集成后端 | `integration-backend` | 桥接校验：权限门控、原生限定（有访客执行器时）、工具前缀一致性 | 跳过 | 拒绝同步 | 不适用（本贡献只做声明） | 拒绝注册 |

## 形态

一个后端声明包含：后端名（注册键，兼默认工具前缀 `"{name}_"`）、传输（子进程命令或 http(s) 端点）、工具前缀（为空回退默认）、工具 allowlist（为空表示全量，条目为完整工具标识）、单次超时、缺省风险。执行仍走已有形态：与后端同插件的 `tool` 定义加 `tool-type` 执行器，或宿主代发的 manifest REST 工具。本贡献只表达连接层事实，不新增执行语义。

## 后端归属与权限

声明本身是纯数据，原生、Lua、Wasm 均可经 manifest 的 `integration_backends` 表声明；程序化注册经原生 `NativeRegistrar::register_integration_backend`、Lua 的 `contribs.integration_backends` 表、Wasm 的声明 `integration_backends` 数组。桥接按两条门控放行：插件必须声明 `integration` 权限；若插件还贡献了访客执行的 `tool-type` 执行器，则插件必须是原生后端（与搜索抓取后端、登录、图片生成的先例一致）。脚本与沙箱后端只能贡献无访客执行器的纯声明式后端。

## 桥接语义

激活期按 owner 过滤本插件的后端并逐项校验：权限缺失直接拒绝同步；有访客执行器却非原生后端同样拒绝；宿主策略（总使能、allowlist）不放行同样拒绝；托管子进程拉起失败同样拒绝。managed 子进程命令必须绝对路径，端口由宿主分配，超时内未就绪即失败且不留残留进程；端点后端只记录不探测（凭据可能只存在于访客侧）。前缀下没有同插件的配对工具只记警告（目录可以滞后发现），不停用。白名单非空时与归属工具求交：条目命名了归属外工具时逐项警告，被排除的前缀工具逐项警告。缺省风险按已知三档映射，未知收紧为执行级；工具自带风险优先，只对无自带风险的配对工具说明其继承后端缺省。停用期先停托管进程再对称移除记录。失败一律大声，不静默降级。

## 与宿主集成的关系

宿主自带的 ssh-wrapper 与桌面驱动走各自的写死装配，本贡献不接管它们。`wf-integration` 为复用提供的只是无插件依赖的构造口：端点优先的传输构造、绝对路径的组件请求、插件作用域的组件标识、带来源标记的命名空间工具规格。目录发现走需求驱动（激活与重载时重验），托管进程由 sidecar 监督器自行保障并反映在快照中，不另起后台轮询。

## 宿主配置与托管

部署方经 bootstrap `PluginConfig` 控制 `integration_enabled`（默认开）与 `integration_allowlist`（默认空即全放行），两者收紧时只有更明确的拒绝文案。托管器按插件加后端名持有记录，重复激活直接返回已记录端点；快照输出插件、后端、传输形态、端点、是否托管、是否就绪、尾部原因、工具前缀、单次超时与缺省风险；托管器在每次激活与停用后整体替换共享快照（`wf-integration` 的 `SharedPluginBackendStatuses`），聚合诊断端点 `GET /api/v1/system/integrations` 的 `plugin_backends` 字段与 CLI、TUI、前端由此读取，不自行轮询。

## 本地扫描

TUI 本地扫描收录后端声明：`integration` 权限门后逐项校验，合法收录、非法记通知，与 CLI 五类同形。快照线协议不动：`CliSnapshot` 只承载界面，后端状态不在此通道。

## 插件作者清单

1. 清单声明 `integration` 权限，并在 `integration_backends` 中逐项描述传输与前缀（或等价的访客声明表）。
2. 用同前缀的 `tool` 定义配对，白名单非空时条目写完整工具标识，执行器走 `tool-type`（需原生后端）或 REST 形态。
3. 托管子进程用绝对路径命令；只读端点走 `endpoint` 形态。
4. 命名保持 `[a-zA-Z0-9-_]`，端点用 http(s)，超时至少 1ms，风险只取三档。
5. 卸载后工具、后端记录与托管进程对称消失；重复注册同名后端被拒绝。
