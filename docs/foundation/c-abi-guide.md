# 原生插件 C ABI 指南

> 面向 C / C++ / Zig / Go（cgo）作者。头文件见
> `crates/foundation/wf-plugin-sdk/c-api/wf_plugin.h`，它是
> `crates/foundation/wf-plugin-sdk/src/native.rs` 的手写镜像；Rust 作者使用
> `wf_plugin_sdk::export_plugin!`，两者符号与结构体字段顺序逐项一致，由 SDK
> 单测 `header_mirror_matches_registrar_field_order` 守护。可构建示例见
> `crates/infra/wf-plugin/examples/native-c/`。

## 一、导出符号

每个原生插件动态库必须导出下列九个 C 符号，全部使用 `extern "C"` 约定，返回
`int32_t`，零表示成功、非零表示失败：

| 符号 | 作用 |
|---|---|
| `wf_plugin_supported_abi_versions` | 返回支持的 ABI 主版本数组，两阶段查询 |
| `wf_plugin_get_manifest` | 返回清单 TOML 字节，两阶段查询 |
| `wf_plugin_on_load` | 加载钩子，接收 `WfPluginContext` |
| `wf_plugin_on_activate` | 启用钩子 |
| `wf_plugin_on_deactivate` | 停用钩子 |
| `wf_plugin_on_unload` | 卸载钩子 |
| `wf_plugin_on_config_change` | 配置变更钩子 |
| `wf_plugin_register_contributions` | 通过 `WfContributionRegistrar` 注册贡献 |
| `wf_plugin_dispatch_handler` | 按类型与名称分发一个行为处理器 |

两阶段规则：输出指针为空时写入所需长度并返回 0；缓冲区不足时把长度更新为所需
值并返回 2，宿主据此重试；其他非零值一律视为失败。宿主与插件取最高公共主版本，
当前唯一版本宏为 `WF_ABI_VERSION_V1`（值为 1）；`WfPluginContext.abi_version`
不匹配时插件应拒绝调用。

## 二、字符串与内存规则

* 跨边界的复杂载荷一律是 NUL 结尾的 JSON 字符串，结构体只做信封。
* 宿主分配所有输出缓冲区，插件只读写宿主缓冲区，不转移分配器所有权，也不得
  保留或释放宿主传入的字符串。
* `WfPluginContext` 的字段在本次调用期间只读：`abi_version`、`plugin_id`、
  `config_json`（配置 JSON，未配置时为 `"{}"` 或空指针，插件按 `{}` 处理）。
* 整数返回码为唯一状态通道，不依赖错误字符串。
* 宿主按序驱动同一动态库的生命周期钩子与注册；作者实现仍需满足线程安全约束，
  共享可变状态自行同步，钩子内不得阻塞等待宿主回调。

## 三、贡献注册器

`wf_plugin_register_contributions` 收到宿主填充的 `WfContributionRegistrar` 结构
体，第一个参数是不透明的宿主句柄 `context`，每个回调返回 0 成功、非 0 失败。
回调分两类：

* 名称型：`register_node_type`、`register_tool_type`、`register_llm_provider`、
  `register_llm_auth`、`register_event_handler`、`register_llm_images`、
  `register_text_analyzer`、`register_vector_encoding`、`register_metadata_extractor`、
  `register_chunk_splitter`、`register_route_selector`、`register_postprocessor`、
  `register_eval_judge`、`register_hook_handler`；`register_middleware` 额外带
  `phase` 字符串与 `priority` 整数。
* JSON 型：`register_tool`、`register_tool_description`、`register_cli_command`、
  `register_completion_source`、`register_setting_field`、`register_tool_summary`、
  `register_markdown_rule`、`register_llm_provider_definition`、`register_workflow`、
  `register_prompt`、`register_fragment`、`register_agent_template`、
  `register_node_template`、`register_trigger`、`register_integration_backend`、
  `register_ui_slot`、`register_workspace_directory`。

行为类注册（节点、工具、编解码、认证、事件、中间件、检索七件套、同步钩子）只
传名称，随后的分发调用按名称路由到 `wf_plugin_dispatch_handler`；描述类注册直接
传完整 JSON 载荷。压缩引擎不在此注册器内：它只能在宿主进程内注册，
`compaction` 权限仅门控压缩同步钩子信号。

## 四、分发表

`wf_plugin_dispatch_handler(handler_type, handler_name, input_json, output_buf,
output_len)` 的 `handler_type` 取值为 `node`、`tool`、`event`、`mw`、
`llm-codec` 之一，`handler_name` 为注册名（`llm-codec` 形如
`{provider}/{op}`）。`input_json` 为宿主序列化后的上下文 JSON，插件把结果 JSON
写入输出缓冲区，同样遵循两阶段长度协议。各类型的输入输出形状与 Rust SDK
`contributions.rs` 中的 `PluginExecutionContext`、`PluginToolContext`、
`PluginEventData`、`PluginLlmCodec` 等一致；工具与事件上下文包含 `config`
字段（最近一次生命周期钩子收到的配置）。

## 五、最小示例

参见 `crates/infra/wf-plugin/examples/native-c/plugin.c`：它实现了版本握手、两阶段
清单、五个生命周期钩子、`tool_types` 注册与单一分发入口，`Makefile` 用 `cc`
编译为共享库。宿主加载时按清单 `plugin.toml` 的 `plugin_type = "native"` 与入口
后缀识别，运行时由 `crates/infra/wf-plugin/src/native/` 解析符号并转发。

## 六、调试与限制

| 现象 | 含义 | 排查 |
|---|---|---|
| 加载报缺少符号 | 九个导出缺一 | 用 `nm -D` 检查导出名与可见性 |
| ABI 版本不匹配 | 插件声明数组与宿主无交集 | 返回 `WF_ABI_VERSION_V1` |
| 返回码 2 | 缓冲区不足 | 宿主会按更新后的长度重试，插件无需自行分配 |
| 注册回调返回非 0 | 宿主拒绝某条贡献 | 检查权限、重名与 JSON 字段 |

限制：原生插件没有专属资源限额，只受外层守卫超时约束；权限声明仅做准入与审计
输入，不做运行时强制，可信度由宿主安装途径承担。
