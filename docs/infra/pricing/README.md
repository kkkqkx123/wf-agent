# wf-pricing

LiteLLM 风格的 LLM token 计价解析器。价格来源有两级：用户在存储中维护的
`pricing_rule` 手动规则永远优先，运行时 LiteLLM 目录快照（`wf-llm-catalog`
的目录服务）是兜底。解析器 trait 定义在 `llm-suite-token`
（`llm_token::PricingResolver`），本 crate 提供存储解析器、provider 命名空间
翻译包装与运行时工厂。完整表与裁剪表都不进仓库、不进二进制：目录在运行时
获取并只驻留内存快照（见 `docs/infra/llm/catalog-builtins.md`）。

## 定位与依赖

- 属 infra 层，依赖：`llm-token`（llm-suite 子模块）、`wf-storage`。
- 上游（指标统计、网关等）通过 `build_mapped_resolver` 获得组合后的解析器，无需感知价格来源。
- 目录服务（`wf-llm-catalog`）自身实现 `PricingResolver`，因此刷新快照后新用量立即使用新价格，无需重建解析器。

## 模块结构

| 模块 | 内容 |
|---|---|
| `resolver.rs` | 共享查找键 `ModelKey`；re-export `PricingResolver` / `ResolvedPricing` trait 与类型 |
| `storage_table.rs` | `StoragePricingResolver`：`wf-storage` 中 `pricing_rule` 存储的内存镜像解析器 |
| `mapped.rs` | `ProviderMappedPricingResolver`：本地 provider id 到 LiteLLM 命名空间的翻译包装，custom 与目录两级分离 |

## 查找键 ModelKey

`(provider: Option<String>, model: String)`。解析时先尝试 `(provider, model)` 精确匹配，未命中则回退到仅按 model 查找，使规则可在未指定 provider 时跨 provider 生效。

## 解析器实现

### StoragePricingResolver（手动规则）

- 数据来源：`StorageContext` 中的 `pricing_rule` 存储（`PricingScope` 映射为 `CacheTokenScope`）。
- 构造时将全部规则加载进内存镜像（`Mutex<HashMap<ModelKey, ResolvedPricing>>`）；后续解析为同步 HashMap 查找，指标热路径上绝不阻塞存储后端。
- 自定义规则变更后需调用 `refresh(&StorageContext)` 重新加载镜像。
- `empty()` 构造空镜像，用作无存储时的 custom 槽位（手动规则缺席，全部回落目录）。

### ProviderMappedPricingResolver（命名空间翻译）

本地 provider id（如 `builtin-azure`）不是合法 LiteLLM 命名空间，而目录中 provider 特化条目以 `azure/gpt-4o` 等形式存储。此包装持有独立（未预先组合）的 custom 与目录解析器及映射表 `HashMap<本地id, 命名空间>`，保证任何 custom 规则都先于任何目录条目被查询：

1. 模型名不含 `/` 且 provider 在映射表中时，构造 `namespace/model` 限定键；
2. custom 依次尝试：限定键（精确）→ 本地 `(provider, model)` → 规范 model-only；
3. 目录依次尝试：限定键 → 已含 `/` 的模型名原样 → 规范回退。

映射表中不存在的 provider 直接走规范回退。

### 目录价格投影（wf-llm-catalog）

目录快照的价格投影由目录服务在刷新时物化（见 `catalog-builtins.md`）：只有上游条目实际携带输入/输出/缓存/阶梯价格字段时才生成价格，没有价格字段的条目只提供元数据、不冒充零价。预估报告不参与计价；provider 自报费用仍由网关透传。

## 运行时工厂（lib.rs）

- `build_mapped_resolver(storage, catalog, mapping)`：custom 为存储解析器（或空镜像），目录为传入的目录服务解析器，两级独立置于 `ProviderMappedPricingResolver`，通过映射表启用 provider 特化计价。

异步（需从存储加载 custom 规则），返回 `Arc<dyn llm_token::PricingResolver>`。无存储时仍可用目录价格。
