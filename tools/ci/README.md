# tools/ci

本地 CI 入口。开发阶段暂不接入 GitHub Actions 等托管 CI，先以脚本形式固定门禁，人和未来的 CI 都调同一个入口。

## 用法

仓库根目录执行：

```shell
bash tools/ci/check.sh
```

fail-fast，任一门禁失败即停。

## 门禁列表

1. 前端 i18n（`lint:i18n`）：fragment 合并、en/zh parity、硬编码扫描、死键报告。
2. 前端类型（`typecheck`）：双 tsconfig 的 `tsc --noEmit`。
3. 前端模板（`check`）：`svelte-check`。
4. 前端单测：`vitest run` 全量。
5. 前端格式：`format:check`（`prettier --check .`）。
6. Rust：`cargo clippy --all-targets --all-features`。
7. 部署模板：`scripts/sync-deploy.sh --check`（只判漂移，不写文件）。

## 有意排除的

`project.inlang/` 下的工具托管文件（如 `.lix`、`cache`、`.meta.json`、自带 `README.md`）由 `.prettierignore` 排除，不进格式门禁，手工格式化会与 inlang 工具链打架。`settings.json` 是手写配置，仍受检查。
