# 组件资源交互闭环与写保护回归修复方案

> 状态：**本轮实施**。
> 前置方案：`docs/plan/component-resource-cascade-governance.md`（D1–D11）、`component-resource-cascade-closure.md`（D12–D20）、`component-resource-cascade-followups.md`（D21–D32）、`definition-config-files-and-tui-resource-actions.md`。本方案继承上述方案的已生效决策，只处理当前代码在「写保护接入、Web 编辑视图/租约、TUI 缓存与事件流」上的断点，并明确其余能力缺口在本轮的边界。

## 1. 背景与问题证据

服务端已经全量接入 `require_lease` / `require_write_guard`，Web 端通过 `EditLockStore` + 临时租约完成取锁，但客户端和交互层还残留以下不一致：

1. **CLI/TUI 定义写没有携带编辑租约与 revision 前置条件**。`wf-cli-shared` 与 `wf-tui` 没有任何 `X-WF-Edit-Lease` / `If-Match` 头：
   - TUI `delete_selected_workflow` 直接 `DELETE /api/v1/workflows/{id}`，服务端返回 `LEASE_REQUIRED`，删除永远失败。
   - CLI `workflow update/delete/rollback/version bump`、`template delete(node/trigger/agent)`、`template rollback`、`template delete --kind workflow`（走 unpublish）、`trigger delete` 同样会收到 400/409。
   - `wf-client` 的 `send` 不接收额外请求头，客户端没有承载写保护头的入口。
2. **Web 编辑视图与租约的双轨竞态**。页面级 `viewTabs` 的 `graph` 与编辑面板内部 `switchTab` 是两条路径：外层走 `requestView → enterEdit`，每次都 `void previous.releaseAndDispose()`（不等待）后立刻 `acquireEditLock()`，并 `session.load(kind, detail.raw)` 重置会话。严格互斥且同标签同一 `clientId` 时会出现自锁窗口；换行前未保存的 JSON/表单/画布编辑会被静默丢弃。
3. **租约获取失败后缺少恢复入口**。`acquire()` 失败仍停留在编辑态，只在保存时由 toast 拦截，页面没有「重试获取」动作；同标签残留租约场景下 `displayHolder` 显示的是自身标签名，难以理解。
4. **TUI 屏幕缓存新鲜度不看请求键**。`is_fresh(kind, ttl)` 只比较 `ScreenKind` 与时间戳，`ScreenRequestKey`（筛选、会话、时间线路径）只用于 inflight 判重；切换会话/筛选后 30–60 秒内会直接展示旧缓存。`invalidate` 不清 inflight，且落地结果是否被接受只看 key 与当前槽位是否相同，无法区分「失效前启动的请求」。
5. **TUI 事件流存在不可达分支**。`EXECUTION_FEED_TYPES` 缺 `AGENT_STEERING_INJECTED`、`AGENT_FOLLOWUP_QUEUED`、`WORKSPACE_FILE_CONFLICT`、`WORKSPACE_LOCK_CHANGED`；服务端 `is_checkpoint_event` 缺 `CheckpointRestoreStarted` / `CheckpointRestoreCompleted`；`DEFINITION_LOCK_CHANGED` 仍在白名单但映射为空，白耗连接流量。
6. **Web 删除没有前置影响预检**。`DefinitionCapabilities` 已能展示依赖影响，但 `runDelete` 直接确认后写，失败信息来自服务端拒绝。

## 2. 决策总表

以下 D33–D44 为本方案最终决策，不再保留未决分支。

| 编号 | 决策点 | 备选 | 最终决策 | 理由 |
|---|---|---|---|---|
| D33 | CLI/TUI 写保护的接入形态 | 各自拼装请求头 / 客户端内全局租约状态 / `wf-client` 提供带头请求入口 + `wf-cli-shared` 短租约助手 | **`wf-client` 新增 `request_json_with_headers`；`wf-cli-shared::edit_lease` 提供 `GuardedKind` 与 `guarded_put/post/delete`：取租约 → 读取当前 revision → 带 `X-WF-Edit-Lease` 与 `If-Match` 执行单次写 → 尽力释放租约** | 命令与单次 TUI 动作耗时远小于 90 秒租约 TTL，不需要后台心跳；把「取锁-读 revision-写-释放」收敛到一处，避免 CLI/TUI 再各写一套 |
| D34 | CLI/TUI 覆盖范围 | 全量重写命令 / 只修 TUI 删除 / 按服务端写守卫清单补齐 | **覆盖所有已接入写守卫、且 CLI/TUI 能触达的写入口**：工作流 update/delete/rollback/version bump/unpublish，节点/触发器/Agent 模板 delete 与 Agent rollback，TUI 工作流删除；创建类 POST 不带守卫 | 与 `require_write_guard` 清单一一对应，修完即不再有「必然 400/409」的客户端写路径 |
| D35 | Web 编辑视图与租约通道 | 删除画布外层入口 / 外层继续走 `enterEdit` 只做幂等 / 外层切换委托编辑面板 `switchTab` | **单一通道**：外层 `requestView` 在 `editMode` 下不调用 `enterEdit`，改为通过 `registerTabSwitcher` 委托编辑面板的 `switchTab`；控制器记录 `lastNonGraphTab`；仅首次进入编辑或切换定义时加载会话与取租约；`enterEdit` 先 `await` 旧租约释放再获取新租约 | 保留面板已有的 flush/冲突检查/画布重载语义，外层与内层 tab 行为一致，不再丢未保存编辑，也消除同标签自锁竞态 |
| D36 | 租约获取失败后的交互 | 后台自动重试抢锁 / 只读态 + 手动重试 | **保持编辑态但只读**：页面顶部在 `editMode && lockStore && !held && !acquiring` 时展示持有者与「重试获取」按钮，点击后重新 `acquire()`；租约查询错误沿用现有 releaseError 重试入口；`displayHolder` 对同 `clientId` 但无 lease 的场景标注为自身标签的残留租约 | 不自动抢锁避免多个标签互抢；同时给出明确的恢复动作与可理解的持有者文案 |
| D37 | Web 删除前置预检 | 维持服务端拒绝 / 确认弹窗前查询影响 / 删除前查询影响并在存在阻塞依赖时阻止 | **`runDelete` 先调用 `getDependencyImpact`；报告内存在 `level === 'error'` 的依赖项时提示受影响数量并中止，其余情况继续走临时租约删除** | 复用已有依赖接口，避免必然失败的写请求；细粒度阻断规则仍以服务端删除保护为准 |
| D38 | TUI 屏幕缓存新鲜度 | 仅按 TTL / 全屏统一 epoch / 请求键 + 分屏 epoch | **`ScreenRequestKey` 增加 `epoch`，缓存条目保存完整请求键；`is_fresh(kind, ttl, key)` 要求键完全相同；`invalidate(kind)` 清除该屏缓存、截断标记与 inflight 并递增该屏 epoch；`drain_data` 只接受与 inflight 槽位完全一致的结果** | 同一屏在筛选/会话/时间线变化或事件失效后，旧结果与旧缓存都不可能再被展示；分屏 epoch 不误伤其它屏在飞请求 |
| D39 | TUI 事件流白名单与映射 | 保留空映射 / 白名单与映射双向对齐 | **`EXECUTION_FEED_TYPES` 增加 `AGENT_STEERING_INJECTED`、`AGENT_FOLLOWUP_QUEUED`、`WORKSPACE_FILE_CONFLICT`、`WORKSPACE_LOCK_CHANGED`，移除 `DEFINITION_LOCK_CHANGED`；`impact_for_event` 删除 `DefinitionLockChanged` 专用分支；服务端 `is_checkpoint_event` 补 `CheckpointRestoreStarted` / `CheckpointRestoreCompleted`；同步更新 `live.rs` 单测** | 消除不可达分支与无效订阅流量，使两路事件流实际送达的事件都有对应失效屏幕 |
| D40 | TUI 资源动作能力（只读快照/导出/导入预览/独立 Definitions 与 Events 屏） | 本轮一并补齐 / 延后 | **本轮不做**，保留 `definition-config-files-and-tui-resource-actions.md` 的原始范围，待本方案的正确性闭环落地后单独立项 | 需要新增屏幕、动作与操作文档，回归面大；本轮聚焦已确认的写保护回归与缓存正确性 |
| D41 | 资源启停影响报告对称性（技能启停返回报告） | 修改响应契约 / 前端去掉误导分支并记录 | **本轮不改服务端响应契约**：工具启停继续返回 `PromoteReportDoc` 并由前端 toast 展示；技能启停保持空响应，前端不伪造报告；后续随 OpenAPI 契约切片统一 | 修改响应体需要刷新 `openapi.json`、重新生成 `schema.d.ts` 与 Rust 客户端，属于契约切片工作 |
| D42 | 草稿 UI 闭环（草稿删除/编辑/新建入口） | 本轮补删除入口 / 延后 | **本轮不做**，草稿面板保持只读校验视图，服务层 `saveDefinitionDraft` / `deleteDefinitionDraft` 保留 | 草稿的定位（导入产物 vs 在线编辑半成品）需要单独的产品决策，本轮不扩大语义 |
| D43 | 组件引用选择器与即时存在性校验 | 本轮做 / 延后 | **本轮不做**，节点引用与配置仍按现有表单 + JSON 编辑，存在性以服务端校验与发布门禁为准 | 需要新的选择器组件与本地校验交互设计，非本轮正确性范围 |
| D44 | 反向依赖索引化与 OpenAPI 强类型化 | 本轮做 / 沿用既有决策 | **沿用 followups 的 D21/D28**，按领域切片推进，不在本轮实施 | 与本轮问题无关，避免扩大改动面 |
| D45 | `openapi.json` 快照缺 `DraftSummaryDoc` 导致 TUI 无法编译 | 仅记录 / 保持现状 / 随本轮刷新快照 | **随本轮刷新 `crates/app/wf-client/openapi.json`**：HEAD 的 `wf-tui/src/fetch/catalog.rs` 引用 `wf_client::models::DraftSummaryDoc`，而快照与 `schema.d.ts` 都缺该类型，`cargo check -p wf-tui` 直接失败；按仓库既有流程用 `WF_REFRESH_OPENAPI=1 cargo test -p wf-server --all-features --lib openapi::tests::committed_snapshot_matches_document` 重新生成。`apps/web-app/src/lib/api/schema.d.ts` 的前端重生成依赖 `tools/openapi-codegen` 的 Node 依赖，本轮不改前端消费该类型的代码，留给具备工具链的环境补跑 | 不刷新快照本方案的所有 TUI 改动都无法通过编译验证；快照是仓库唯一契约来源，按既有流程刷新不引入新契约 |

## 3. 实施任务

### 任务一：CLI/TUI 定义写接入编辑租约（D33、D34）

- 影响文件：
  - `crates/app/wf-client/src/client.rs`：新增带额外请求头的 JSON 请求入口 `request_json_with_headers`，继续走 `read_envelope` 统一解包。
  - `crates/app/cli/wf-cli-shared/src/edit_lease.rs`（新增）、`crates/app/cli/wf-cli-shared/src/lib.rs`：`GuardedKind`、`guarded_put`、`guarded_post`、`guarded_delete`、`CLI_OWNER_NAME`、`TUI_OWNER_NAME`。
  - `crates/app/cli/wf-cli-shared/src/cmd/workflow.rs`：update、delete、version bump、rollback。
  - `crates/app/cli/wf-cli-shared/src/cmd/template.rs`：node/trigger/agent delete、agent rollback、workflow unpublish。
  - `crates/app/cli/wf-cli-shared/src/cmd/trigger.rs`：trigger delete。
  - `crates/app/cli/wf-tui/src/tui/actions/workflow_approval.rs`：工作流删除走 `guarded_delete`。

### 任务二：Web 编辑视图单轨与租约重取（D35、D36）

- 影响文件：
  - `apps/web-app/src/lib/templates/template-edit-session.svelte.ts`：`enterEdit` 幂等与等待旧租约释放；`requestView` 编辑态委托切换；`registerTabSwitcher`、`applyEditTab`、`retryAcquireLock`、`needsLockAcquire`。
  - `apps/web-app/src/lib/components/domain/TemplateEditPanel.svelte`：向控制器注册 `switchTab`。
  - `apps/web-app/src/lib/components/domain/templates/TemplateEditSection.svelte`：内层 tab 变化改走 `applyEditTab`，传递注册回调。
  - `apps/web-app/src/routes/templates/[kind]/[id]/+page.svelte`：编辑态只读时展示持有者与「重试获取」按钮。
  - `apps/web-app/src/lib/stores/edit-lock.svelte.ts`：同 `clientId` 无租约场景的 `displayHolder` 文案。
  - `apps/web-app/messages/fragments/*.json`（中英文）：新增重试获取相关文案键。

### 任务三：Web 删除前置影响预检（D37）

- 影响文件：`apps/web-app/src/lib/templates/template-edit-session.svelte.ts`（`runDelete` 前调用 `getDependencyImpact`）、`apps/web-app/messages/fragments/*.json`。

### 任务四：TUI 缓存键化与事件流对齐（D38、D39）

- 影响文件：
  - `crates/app/cli/wf-tui/src/state.rs`：`ScreenRequestKey.epoch`、`CachedScreen`、`is_fresh`、`invalidate`、`epoch`、单测。
  - `crates/app/cli/wf-tui/src/tui/data_cache.rs`：`request_data`、`drain_data`。
  - `crates/app/cli/wf-tui/src/tui/tabs.rs`：读取缓存条目结构。
  - `crates/app/cli/wf-tui/src/live.rs`：白名单与映射、单测。
  - `crates/app/wf-api/src/infra/subscription.rs`：`is_checkpoint_event` 补齐两类恢复事件与其单测。

### 任务五：编译、单测与补丁

- 刷新 OpenAPI 快照（D45）：`WF_REFRESH_OPENAPI=1 cargo test -p wf-server --all-features --lib openapi::tests::committed_snapshot_matches_document`。
- Rust：`cargo check -p wf-tui -p wf-server -p wf-cli-shared -p wf-headless --all-targets` 与相关包单测（`wf-tui` 缓存/事件单测、`wf-cli-shared` 租约单测、`wf-api` 订阅过滤单测）。
- 前端：`node scripts/merge-fragments.mjs`、`node scripts/check-i18n.mjs` 已执行；`svelte-check` 受环境缺 Node 依赖限制，由具备依赖的环境补跑。
- 基于 `git diff` 生成完整 patch（含方案文档与快照）。

## 4. 验证口径

- CLI/TUI 的每次受保护写在抓包或单测层面都带 `x-wf-edit-lease` 与 `if-match`，写后租约被释放；服务端不再返回 `LEASE_REQUIRED`。
- Web 在外层 tab 的 `preview/edit/graph` 之间来回切换时：不重取租约、不重载会话、未保存编辑保留；首次进入编辑或切换定义才获取新租约。
- 租约被他人持有时进入编辑态为只读并能通过按钮重试获取；同标签残留租约提示可理解。
- TUI 切换会话或筛选后不展示旧缓存；`invalidate` 之后旧请求落地会被丢弃；新事件类型出现在白名单且服务端 checkpoint 过滤包含恢复开始/完成。
- Web 删除前查询依赖影响，存在 error 级依赖时中止并提示。

## 5. 风险与开放项

- **CLI/TUI 写路径的 revision 读取**：写前读取当前 revision 与该命令的锁在同一租约下完成，避免读取与写入之间被其它写者插入；仍不做幂等重试。
- **Web 前端未运行 svelte-check**：本轮 TS/Svelte 改动需在具备 Node 依赖的环境补跑 `npm run check`、`npm run lint:i18n`、`npm run lint:ui`。
- **租约释放失败**：CLI/TUI 释放失败不覆盖写入结果，残留租约在 90 秒 TTL 后自动失效。
- **未纳入本轮的能力项**：TUI 资源动作与独立屏幕（D40）、技能启停影响报告（D41）、草稿 UI 闭环（D42）、引用选择器（D43）、反向依赖索引与契约切片（D44）。
