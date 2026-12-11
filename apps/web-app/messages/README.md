# i18n 文案目录

本目录存放前端全部用户可见文案。

## 唯一事实来源

- `fragments/<模块>.<locale>.json` 是唯一需要手工编辑的文件。
- `en.json` 与 `zh.json` 是生成产物，由 fragments 合并而来，不要直接修改。
- 直接改顶层文件的内容会在下一次 `npm run dev` / `npm run build` / `npm test` 时被 `scripts/merge-fragments.mjs` 清除。

## 编辑规则

- 按模块选择 fragment：公共文案放 `common`，布局与导航放 `config` / `layout`，业务领域放 `domain`，页面放 `pages`，聊天放 `chat`。
- 同一个键必须同时存在于对应的 `*.en.json` 与 `*.zh.json`，且键集合完全一致，否则合并脚本直接失败。
- 键名使用点分的小写语义路径，例如 `page.resources.probe.send`。
- 英文文案写入 `.en.json`，中文文案写入 `.zh.json`；代码文件中只允许出现键名，不允许出现中文或硬编码的用户可见字符串。
- 带插值的文案使用 `{name}` 形式，并在两种语言中保持相同的占位符集合。
- 协议线级标识符、格式字面量、指标缩写和语言自称等不翻译的值，需加入 `scripts/check-i18n-coverage.mjs` 的免翻译白名单，而不是新增文案键。

## 日常命令

```shell
node scripts/merge-fragments.mjs   # 从 fragments 重新生成 en.json / zh.json
npm run lint:i18n                  # 校验 en/zh 一致性、硬编码文案与死键
npm run build                      # 构建前会自动执行合并
```

## 新文案流程

1. 在对应的 `*.en.json` 与 `*.zh.json` 中添加同名键。
2. 运行 `node scripts/merge-fragments.mjs` 生成顶层文件。
3. 运行 `npm run lint:i18n`，确认一致性、覆盖率检查通过。
4. 提交时只关注 fragments 的改动；顶层文件随生成结果一并提交即可。
