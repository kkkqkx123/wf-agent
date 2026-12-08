# 远端模式功能文档

远端模式采用“远端执行节点 + 本地管理面”的职责划分：远端只保留执行能力，本地管理端持有注册表、SSH 隧道、备份索引和备份文件。

本目录整理远程服务模式与 `ssh-wrapper` 远端工具两种机制的功能文档：

* [`modes-overview.md`](modes-overview.md)：本地、`ssh-wrapper`、远程服务三种模式总览与差别清单。
* [`mode-implementation.md`](mode-implementation.md)：各逻辑（调用链、审批、检查点、溢写、路径、部署探活等）的具体实现说明。
* [`upper-layer-differences.md`](upper-layer-differences.md)：对上层的区别（模型调用视角、前端、TUI/CLI）。
* [`backup.md`](backup.md)：备份数据来源、触发方式、请求与落盘流程、保留策略、查询入口。
* [`error-handling.md`](error-handling.md)：各阶段失败的判定、状态记录、可见性、重试与已知边界。

配置示例见 `config-examples/server/backends.toml`，连接与发现的总览见 `docs/features/server-handling-and-discovery.md`。

远端部署（安装、启停、升级、卸载）属于同一 `backends` 域的另一半能力：产物默认远端下载，配置/脚本从管理端部署源目录按 `config`/`full` 范围传输，卸载一次删净安装根目录，独立 `probe` 给出部署判定，不维护 `desiredState`。写动作提交必须携带预检 `plan_id`，apply 重算后漂移即失败；客户端等待超时只是停止观察，不等于部署失败。连接保活与关闭语义仍按服务层关闭顺序处理。并发前提与明确不做的能力见 `docs/archive/remote-deploy-job-boundaries.md`。
