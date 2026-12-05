# 提示词缓存配置与请求级策略设计

本文参考 pi（`packages/ai` 与 `packages/coding-agent`）对提示词缓存的处理，梳理当前项目在 Anthropic 显式缓存上的配置、默认值与一次性侧调用策略问题，并给出按阶段落地的修改方案。本文不包含缓存保温（cache warming），该能力单独评估。

## 一、pi 的做法摘要

pi 把提示词缓存拆成三层：

- 协议层：Anthropic 请求在 system、最后一个工具声明、最后一条消息上写入 `cache_control`；`cacheRetention` 支持 `short` / `long` / `none`，`long` 映射为 `ttl: "1h"`。
- 配置层：模型目录用 `promptCache: { short, long }` 声明缓存寿命；`compat.supportsLongCacheRetention` 控制是否接受 1h 档位；自定义 provider 可覆盖。
- 请求层：会话请求继承缓存配置；压缩、摘要等一次性请求显式传 `cacheRetention: "none"`，避免写入不会被复用的前缀。

pi 的默认策略是“默认开启短期缓存，只有明确的一次性调用才关闭”，而不是“默认关闭、每个调用点自行开启”。

## 二、当前项目问题清单

| 编号 | 问题 | 位置 | 影响 |
|---|---|---|---|
| 1 | Anthropic 官方 profile 样例与内置模板都没有启用 `prompt_caching` | `.wf-user/llm-profiles/anthropic/*.toml`、`crates/app/wf-api/src/llm/llm_profile.rs` | 开箱即用时 Anthropic 请求完全不发送 `cache_control`，缓存能力等于没有 |
| 2 | `prompt_caching.ttl` 没有校验，任意字符串都会透传到 provider | `crates/infra/wf-config/src/processor/llm_profile.rs` | 拼错 `"1h"` / `"5m"` 时首个真实请求才报错，错误发现晚且信息不明确 |
| 3 | profile 创建、更新与校验接口只走 LLM 运行时的基础校验，不走配置层校验 | `crates/app/wf-api/src/llm/llm_profile.rs` | 新增的 TTL 校验无法通过 API 生效，文件加载与 API 写入行为不一致 |
| 4 | 一次性侧调用没有关闭缓存的统一入口 | `title`、`recap`、`single_shot`、`handoff`、`rag_completion`、审批 | profile 一旦开启缓存，标题、摘要、审批、RAG 合成都会写缓存；这些前缀不会被复用，属于纯成本 |
| 5 | 配置样例中的顶层字段被错误嵌套在 `[tool_call_protocol]` 下 | `.wf-user/llm-profiles/anthropic/*.toml`、`openai/gpt-4o.profile.example.toml` | `context_window_size`、`timeout`、`max_retries` 被静默忽略；新增 `[prompt_caching]` 也无法可靠表达 |
| 6 | 文档只列出 `prompt_caching` 字段名，没有语义、档位和请求分类说明 | `docs/config/llm.md` | 使用者无法判断何时开启、1h 档位的前置条件以及哪些调用不会缓存 |
| 7 | 1h 写入成本按 5m 费率估算，用量模型没有 1h 写入拆分 | `llm-suite` codec 与 `wf-pricing` | 使用 1h 档位时成本报表偏低；属于共享子模块的后续修复 |
| 8 | Anthropic 断点包含冗余的“首条消息”断点 | `llm-suite` 的 Anthropic caching | 4 个断点中有一个被最后一条消息断点完全覆盖；属于共享子模块的后续修复 |
| 9 | OpenAI 没有会话级 `prompt_cache_key` 与长保留配置 | `llm-suite` 的 OpenAI codec | 自动缓存命中率依赖前缀哈希；属于共享子模块的后续修复 |

## 三、目标与非目标

目标：

- 官方 Anthropic profile 默认启用短期提示词缓存。
- 配置层对 `prompt_caching` 做 fail-fast 校验，并与 API 写入路径一致。
- 一次性侧调用统一在请求级关闭缓存，交互式会话与 agent/workflow 继承 profile 配置。
- 文档与样例准确描述语义。

非目标：

- 不引入缓存保温。
- 不修改 `llm-suite` 子模块；断点位置、1h 用量拆分与 OpenAI 缓存键作为后续独立任务。
- 不新增 TUI/Web 的 profile 编辑表单；当前 profile 通过 TOML 与 API 管理。

## 四、配置语义

`LlmProfile.prompt_caching` 是可选的 profile 级默认值：

```toml
[prompt_caching]
# ttl 省略：provider 默认 5 分钟档位
# ttl = "5m"
# ttl = "1h"   # 需要端点支持扩展档位
```

- 表不存在：关闭显式缓存。
- 表存在且 `ttl` 省略：发送 `cache_control`，不指定 `ttl`，由 provider 使用默认 5 分钟。
- `ttl = "5m"`：显式短期档位。
- `ttl = "1h"`：显式长期档位；若 `compat.supports_long_cache_retention = false`，配置校验失败。
- 其他值：配置加载与 API 校验失败。

请求级 `LlmRequest.prompt_caching` 覆盖 profile 默认值。当前只在 Anthropic codec 生效。

## 五、请求分类策略

继承 profile 配置：

- 交互式 chat 与工具轮次。
- agent loop 的模型调用。
- workflow 的 LLM 节点。
- 交互式脚本会话。

显式关闭：

- 标题生成。
- 会话回顾。
- 同步摘要 `summarize_once`。
- handoff 文档生成与重试。
- checkpoint 审批复核。
- 工具审批裁决。
- RAG 合成与查询改写等一次性 completion。

压缩/摘要工作流目前通过 workflow LLM 节点执行，无法在请求级区分；后续可给 workflow LLM 节点增加缓存开关，或要求压缩使用独立的不启用缓存的 profile。本期在文档中说明该边界。

## 六、阶段任务

### 阶段一：请求级 opt-out 基础设施

- 在 `wf-types` 的请求构造模块新增 `prompt_caching_disabled()` 与 `without_prompt_caching()`，并导出 `PROMPT_CACHE_TTL_SHORT` / `PROMPT_CACHE_TTL_LONG`。
- 保持 `new_llm_request()` 的中性默认值不变：是否缓存仍由 profile 与具体调用点决定。

### 阶段二：配置校验与 API 一致性

- 在 `wf-config` 的 profile 校验中增加 TTL 白名单校验，以及 `1h` 与 `supports_long_cache_retention = false` 的冲突校验。
- profile 创建、更新与校验接口在 LLM 运行时基础校验之后，再执行配置层校验，保证 TOML 加载与 API 写入行为一致。

### 阶段三：默认值与一次性调用

- Anthropic 内置模板设置 `prompt_caching: Some(LlmPromptCaching { ttl: None })`。
- 四个 Anthropic 官方 profile 样例增加 `[prompt_caching]`，并修正顶层字段被嵌套在 `[tool_call_protocol]` 下的问题；顺带修正 `openai/gpt-4o` 样例的同类布局问题。
- 标题、回顾、摘要、handoff、RAG 合成、checkpoint 审批与工具审批统一使用请求级 opt-out。

### 阶段四：文档与部署模板

- `docs/config/llm.md` 增加提示词缓存章节。
- `config-examples/llm-profiles/default.profile.example.toml` 增加注释示例。
- 运行 `scripts/sync-deploy.sh` 同步 `deploy/templates`，只保留与本次相关的 profile 变更。

## 七、验证

- `cargo fmt --all`。
- `cargo test -p wf-types llm::request_builder`。
- `cargo test -p wf-config processor::llm_profile`。
- `cargo check -p wf-api -p wf-execution-shared -p wf-agent -p wf-runtime`。
- 确认 `deploy/templates` 与 `.wf-user/llm-profiles/anthropic` 内容一致。

## 八、llm-suite 子模块修复（已落地）

- 移除 Anthropic 首条消息的冗余断点，保持 system、最后一个工具、最后一条消息。
- 在用量模型中加入 1h 写入 token 拆分，并按 1h 费率计费；`wf-pricing` 同步映射 LiteLLM 的 `cache_creation_input_token_cost_above_1hr`。
- 为 OpenAI 增加 `prompt_cache_key` 与 `prompt_cache_retention` 的类型化请求字段，替代仅靠 `parameters` 透传；类型化字段优先于透传参数。
- 增加 `compat.supports_cache_control_on_tools`，不支持工具断点的兼容端点只保留 system 与最后一条消息断点。
- 请求级缓存覆盖在只设置 OpenAI 字段时继承 profile 的 Anthropic TTL，避免把 `ttl: None` 误当作重置。
- 补丁文件：`llm-suite-prompt-cache.patch`（需在 `crates/infra/llm-suite` 子模块内应用）。

## 九、风险

- 官方 Anthropic profile 默认启用缓存会改变成本结构：长前缀首次请求产生写入溢价，后续命中才节省。一次性调用已显式关闭，交互式场景应整体为正收益。
- 第三方 Anthropic 兼容端点若不接受 `cache_control`，需要删除该 profile 的 `[prompt_caching]` 表；当前没有 provider 级全局关闭开关。
- 压缩工作流仍可能继承缓存配置；在 workflow 节点级开关落地前，建议压缩任务使用独立的、不启用缓存的 profile。
