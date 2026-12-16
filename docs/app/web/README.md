# Web 前端页面文档

> 范围：`apps/web-app` 各页面（Git 工作台、Chat 转录复制）
> 按键速查：[../webapp/03-git-key-bindings.md](../webapp/03-git-key-bindings.md)（按键清单与 lazygit 键位对照）

Git 页是仓库的可视工作台：左侧面板浏览文件、分支、提交等对象，右侧主视图预览 diff 并执行暂存与冲突解决，底部按键输入与状态条提供 lazygit 风格的单键操作。页面只经 `services/git.ts` 与后端 `wf-api` 的 git 域交互，不直接拼装命令。Chat 页的历史复制规则见索引中的复制文档：全部入口复制存储原文，与显示截断解耦。

## 文档索引

| 文档 | 内容 |
|------|------|
| [git-page-ux Git 页面交互逻辑](./git-page-ux.md) | 布局、导航、选择模型、暂存、冲突解决、动作下发、合并流程、过滤、终端、实时刷新，以及与 lazygit 的设计取舍 |
| [chat-transcript-copy Chat 页面历史复制](./chat-transcript-copy.md) | 逐条消息、代码块、工具输入与输出、推理与整段记录的复制入口、复制源文本口径与边界 |
