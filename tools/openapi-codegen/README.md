# openapi-codegen

从 `wf-server` 的 OpenAPI 快照离线生成 TypeScript 类型的独立工具包。  
**不进入 `apps` workspace**，与 web-app 依赖树隔离。

## 为何独立

- `openapi-typescript` 的 peer 为 `typescript ^5.x`，在 TypeScript 7 下运行时失败。
- web-app 使用 TS7（`svelte-check`）；本包锁定 TS5，仅在需要重新生成时安装/运行。
- 生成物直接写正式路径并入库；本目录不保留中间产物。

## 依赖

| 包 | 版本 |
|----|------|
| `openapi-typescript` | `^7.4.4` |
| `typescript` | `^5.9.3`（满足 peer） |

Node.js `>=22`。

## 使用

```bash
# 1. 若注解/文档结构有变更，先刷新快照（在仓库根目录）
WF_REFRESH_OPENAPI=1 cargo test -p wf-server --all-features --lib openapi::tests::committed_snapshot_matches_document

`--all-features` 是必须的：`openapi` 模块被 `file-checkpoint` / `git-fs` / `pty` / `rag-vector` / `backends` / `metrics` 联合门控，少一个特性该模块连同快照测试都不会参与编译（`--no-default-features` 下测试数会是 0）。代价是首次要编 wasmtime，约十分钟。`--lib` 只编库测试目标。

# 2. 安装（仅首次或依赖变更时）
cd tools/openapi-codegen
npm install

# 3. 从快照生成（读后端快照，直写正式类型文件）
npm run gen
```

- **输入**：`../../crates/app/wf-client/openapi.json`（仓库提交的 golden-file 快照，由后端测试写出与校验）
- **输出**：`../../apps/web-app/src/lib/api/schema.d.ts`（提交入库）

## 日常校验（不重新生成时）

```bash
cargo test -p wf-server --all-features --lib openapi::tests::committed_snapshot_matches_document
```

快照漂移会使测试失败；需要更新类型时再走上面 1→4。

## 约定

- 不在本目录保留中间产物。
- 不在 web-app 内声明 `openapi-typescript` / `gen` 脚本，避免双源。
- 流式（SSE/WS）类型不由本工具生成，在 web-app 侧独立维护。

## 契约门禁（`npm run gen:check`）

`gen:check` 会：

1. 用已提交快照重新生成一份临时 `schema.d.ts`，与入库文件逐字比对（漂移即失败）；
2. 对照 `untyped-allowlist.json` 校验泛型 `*_Value` 响应与空请求体：新增未类型化端点直接失败，已类型化的端点必须同步从 allowlist 删除（棘轮只减不增）；
3. `npm run check` 额外执行 `cargo check -p wf-client`，确保生成客户端可编译。Web 侧另跑 `npm --prefix ../../apps/web-app run check`。

刷新快照并确认类型迁移后，执行 `npm run gen && npm run gen:check:write-allowlist` 更新白名单，再跑 `npm run check`。
