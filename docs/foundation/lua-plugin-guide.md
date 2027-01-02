# Lua 插件作者指南

> 面向插件作者。宿主实现见 `crates/infra/wf-plugin/src/lua/`，
> 限额与状态保护见 `crates/infra/wf-plugin/src/lua/pool.rs` 与 `plugin.rs`。

## 一、总体模型

Lua 插件是一个在受限解释器中求值的脚本，全局表 `plugin` 是唯一入口。清单
`plugin.toml` 的后端类型写 `lua`（或入口以 `.lua` 结尾时自动推断）。宿主在加载
时求值脚本并调用 `plugin.register_contributions()` 收集声明，在生命周期节点调用
对应钩子，在分发时调用行为函数。

沙箱基线：脚本在裁剪过的标准库环境中运行，带超时、内存上限与执行钩子；每次
调用前重新装载限额，调用失败按插件错误上报。超时或超内存后宿主会在新解释器
上重建状态：重新求值脚本、重新收集贡献并把已注册处理器的注册键重绑到新状态，
最后以最近一次配置重放 `plugin.on_load`。

## 二、生命周期钩子

`plugin` 表上可选的函数：

| 钩子 | 入参 | 说明 |
|---|---|---|
| `on_load(ctx)` | `{ plugin_id, config }` 上下文表 | 加载时调用，返回值忽略 |
| `on_activate(ctx)` | 同上上下文表 | 启用时调用 |
| `on_deactivate(ctx)` | 同上上下文表 | 停用时调用 |
| `on_unload(ctx)` | 同上上下文表 | 卸载时调用 |
| `on_config_change(config)` | 新配置表本身 | 配置变更时调用 |

脚本必须把入口表赋给全局变量 `plugin`（而不是 `return`）；全局 `plugin` 缺失或
不是表时加载直接失败。

最近一次 `on_load` / `on_activate` / `on_config_change` 收到的配置会记在宿主
侧，作为工具与事件处理器上下文中的 `config` 字段；状态重建后也用该配置重放
`plugin.on_load`，脚本无需自行跨重建保存配置。

## 三、贡献声明

`plugin.register_contributions()` 返回一张表，宿主只识别下列键，未知键忽略：

| 键 | 形状 | 说明 |
|---|---|---|
| `node_types` | `{ [名称] = { execute = fn(ctx) } }` | 工作流节点执行，返回 `{ outputs = ... }` |
| `tool_types` | `{ [名称] = { execute = fn(ctx) } }` | 工具执行，返回 `{ result = ... }` |
| `event_handlers` | `{ [事件类型] = { handle = fn(evt) } }` | 事件处理 |
| `hook_handlers` | `{ [名称] = { handle = fn(arg) } }` | 同步钩子，返回三态结果 |
| `middleware` | `[{ phase = "...", priority = 0, handle = fn(context, next) }]` | 中间件，`next` 可调用一次；返回布尔或 `{ proceed, context }` 信封 |
| `llm_codecs` | `{ [名称] = { build_request, parse_response, ... } }` | 模型编解码实现表 |
| `llm_auths` | `{ [名称] = { describe, login_start, ... } }` | 模型认证实现表 |
| `tools` | 数组，元素同 `wf-types` 的 `Tool` | 声明式工具定义，缺省字段自动补全，非法条目按索引报错 |
| `tool_descriptions` | 数组，元素同 `ToolDescriptionData` | 声明式工具描述，缺省 `type = "tool"`、空参数表 |
| `integration_backends` | 数组，元素同 `PluginIntegrationBackend` | 外部集成后端声明 |

处理器入参上下文表字段：

* 节点：`node_id`、`inputs`、`config`。
* 工具：`args`、`config`（最近一次生命周期钩子收到的配置）。
* 事件：`event_type`、`data`、`config`。
* 同步钩子：`data`、`snapshot`（无快照时为 `nil`）。

`tools` 与 `tool_descriptions` 走统一 JSON 桥转换，字段按 `wf-types` 的强类型
模型解析；只填 `id` 的最小写法合法，`name` 缺省取 `id`，`description` 缺省为
空串，`tool_type` 缺省为 `stateless`。

## 四、最小示例

```lua
plugin = {}

function plugin.on_load(ctx)
  plugin.config = ctx.config or {}
end

function plugin.register_contributions()
  return {
    tool_types = {
      echo = {
        execute = function(ctx)
          return { result = { echo = ctx.args } }
        end,
      },
    },
    tools = {
      { id = "echo", parameters = { type = "object" } },
    },
  }
end
```

对应的 `plugin.toml` 需声明 `tool` 权限并在 `tools` 表中列出同名条目，否则注册
阶段会因权限或清单校验失败。

## 五、调试与限制

| 现象 | 含义 | 排查 |
|---|---|---|
| `lua plugin has no hook ...` | 钩子缺失 | 可选钩子缺失只记调试日志，不会失败 |
| `invalid tool at index N` | 声明式工具字段非法 | 对照 `wf-types` 的 `Tool` 必填字段 |
| 超时或内存超限 | 执行钩子中断 | 检查循环与分配；重建后处理器键会重绑到新状态 |
| 重建被中止 | 新脚本不再声明某个已注册回调 | 保证同一脚本在重建后仍能声明相同名称的处理器 |

限制：Lua 没有界面五段、检索七件套、镜像生成与程序化控制通道；工具定义以外的
反射式宿主回调（网络、文件）不开放，需要触网能力时改用原生后端。
