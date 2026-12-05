# 远端工具集成端到端验证归档

> 范围：wf-agent 侧远端工具链（`wf-integration::remote_tool` + `wf-tools::predefined::remote_tool` 显式/代理模式 + 配置装配）对真实 ssh-wrapper 后端的端到端验证
> 基线：wf-agent `46301291`（含远端工具实现），ssh-wrapper `8ceba53`，devs 工具链 stable（rustc 1.100.1）
> 状态：已执行归档；Layer-4 整机回路因需模型凭证未执行，标记为手工

## 1. 验证环境

所有验证均在 devs 执行（本地 lld 链接内存不足，整机测试只上 devs）。

| 项目 | 取值 |
|------|------|
| 仓库 | `/data/kkkqkx/wf-agent/repo`（与本地 `46301291` 同步） |
| 编译目标目录 | `/data/kkkqkx/wf-agent/target` |
| 对端二进制 | `/data/kkkqkx/ssh-wrapper/target/debug/ssh-wrapper`（由 `8ceba53` 本地构建） |
| 远端目标 | 本机环回 `127.0.0.1:22`，OpenSSH 可达 |
| 测试密钥 | `/data/kkkqkx/wf-agent/test-keys/loop`（专用测试钥，公钥已追加本机 `authorized_keys`） |
| 测试连接配置 | `/data/kkkqkx/wf-agent/test-keys/ssh-wrapper-test-config.json`（连接名 `test-loop`，全量工具白名单，无远端根约束） |
| 主机密钥 | 对端信任即记录（TOFU），首次连接自动建档，无需预置 |
| 测试固件 | 环境变量门控：`WF_REMOTE_TOOL_BIN` / `WF_REMOTE_TOOL_CONFIG` / `WF_REMOTE_TOOL_CONN` |

判定通用约定：成功路径期望零退出码且 JSON 包络可解析；失败路径期望零退出码 + `success=false` + 稳定 `error.code`（仅进程级调用失败才非零退出）。

## 2. 分层与用例总览

| 层 | 验证对象 | 载体 | 结果 |
|----|----------|------|------|
| Layer-0 | 桩单测：逻辑自洽 | `cargo test` 三个 crate | 通过 |
| Layer-1 | 对端契约：真实 SSH 上的清单/运行/信封 | `test-keys/layer1-verify.py` 断言脚本 | 9/9 通过 |
| Layer-2 | 本仓客户端：命令拼装/超时/解析/分类 | `wf-integration/tests/remote_tool_live.rs`（常忽略） | 2/2 通过 |
| Layer-3 | 注册表语义：显式与代理经执行器链路 | `wf-tools/tests/remote_tool_live.rs`（常忽略） | 2/2 通过 |
| Layer-4 | 整机回路：模型驱动的端到端调用 | 需模型凭证 | 未执行（手工） |

## 3. Layer-0 桩单测

| 用例 | 意图 | 判定 | 状态 |
|------|------|------|------|
| `wf-integration` 单测 70 项 | 客户端拼装/超时/信封解析/错误分类分支覆盖 | 全部通过 | 已接入 |
| `wf-config` 单测 405 项 | 含 `[remote_tool]` 配置校验与转换 | 全部通过 | 已接入 |
| `wf-tools` 单测 471 项 | 含显式注册/代理组合/路径解析/失败映射 | 全部通过 | 已接入 |
| `wf-runtime` 接线编译 | 运行时装配类型级正确 | `cargo check -p wf-runtime --all-targets` 通过 | 已接入 |
| 触及文件 clippy | 新增代码无新警告 | 零警告 | 已接入 |

## 4. Layer-1 CLI 契约（真实 SSH）

载体：`/data/kkkqkx/wf-agent/test-keys/layer1-verify.py`，直调对端二进制 `tool run <tool> --conn test-loop --json`，逐项断言后清理 ` /tmp/wf-remote-verify-layer1`。

| 用例 | 步骤 | 期望结果 | 实际 |
|------|------|----------|------|
| 工具清单 | `tool list --json` | 11 个工具，`riskLevel` 仅 `read_only`/`write`/`execute` | 通过 |
| exec | `{"command": "echo hello-remote && mkdir -p <scratch>"}` | `success=true`，`exitCode=0`，stdout 含 `hello-remote` | 通过 |
| write_file | `{"path": "<scratch>/a.txt", "content": "line1\nline2\n"}` | `success=true`，`data.bytes=12` | 通过 |
| read_file | `{"path": "<scratch>/a.txt"}` | `success=true`，`data.content` 原样 | 通过 |
| list_dir | `{"path": "<scratch>"}` | `success=true`，条目含 `a.txt` | 通过 |
| stat | `{"path": "<scratch>/a.txt"}` | `success=true`，`data.size=12` | 通过 |
| grep | `{"pattern": "line1", "path": "<scratch>"}` | `success=true`，stdout 含 `line1` | 通过 |
| glob | `{"pattern": "*.txt", "path": "<scratch>"}` | `success=true`，stdout 含 `a.txt` | 通过 |
| 缺失文件信封 |读不存在路径 | 零退出码，`success=false`，`error.code=not_found` | 通过 |
| 未知工具信封 | `tool run nosuchtool` | 零退出码，`success=false` | 通过 |

## 5. Layer-2 客户端实况

载体：`crates/infra/wf-integration/tests/remote_tool_live.rs`，`#[ignore]`，环境变量门控。

| 用例 | 步骤 | 期望结果 | 实际 |
|------|------|----------|------|
| 清单拉取与命令执行 | `list_tools` 后 `run_tool("exec", {"command": "echo live-ok"})` | 清单 ≥11 项且含 `exec`；`outcome.success`，stdout 含 `live-ok` | 通过 |
| 写读往返与失败映射 | 先 `exec mkdir` 建目录，再 `write_file`/`read_file` 往返，最后读缺失文件并 `exec rm -rf` 清理 | 写读成功且内容一致；缺失文件 `error.code=not_found`；清理成功 | 通过 |

注：写用例初版失败，暴露真实契约差异——远端 `write_file` 默认不建父目录（本地则总是建），缺父目录报 `io_error`。代理层已用 `create_dirs: true` 对齐本地语义，显式模式由模型按参数显式声明；差异见第 8 节，不属缺陷。

## 6. Layer-3 注册表实况

载体：`crates/engine/wf-tools/tests/remote_tool_live.rs`，`#[ignore]`，与 Layer-2 同一组环境变量。

| 用例 | 步骤 | 期望结果 | 实际 |
|------|------|----------|------|
| 显式注册与执行 | `register_remote_tools` 拉全量清单，注册表执行 `remote_exec {"command": "echo live-explicit"}` | 注册数 ≥11；执行成功，结果含 `live-explicit` | 通过 |
| 代理写读往返 | `register_remote_proxy`（远端根为测试临时目录）后，经注册表执行 `write_file`（相对路径）→ `read_file` → `execute_command rm -rf` 清理 | 写读成功且内容一致；清理成功 | 通过 |

## 7. Layer-4 整机回路（未执行）

需模型凭证与可用的远端连接配置，属手工验证：以自然语言指令驱动 agent 调用显式 `remote_*` 工具与代理覆盖的本地同名工具，核对审批面展示的连接信息、风险分级与执行结果。运行时装配仅做类型级接线，已由 Layer-0 的 `wf-runtime` 编译检查覆盖。

## 8. 复跑手册

```sh
# devs 环境（仓库与 target 目录约定见第 1 节）
export PATH=/home/itc/.cargo/bin:/usr/bin:/bin
export RUSTUP_TOOLCHAIN=stable
export CARGO_TARGET_DIR=/data/kkkqkx/wf-agent/target
export WF_REMOTE_TOOL_BIN=/data/kkkqkx/ssh-wrapper/target/debug/ssh-wrapper
export WF_REMOTE_TOOL_CONFIG=/data/kkkqkx/wf-agent/test-keys/ssh-wrapper-test-config.json
export WF_REMOTE_TOOL_CONN=test-loop
cd /data/kkkqkx/wf-agent/repo

# Layer-1
python3 /data/kkkqkx/wf-agent/test-keys/layer1-verify.py   # 期望 layer1: pass=9 fail=0

# Layer-2 / Layer-3
cargo test --locked -p wf-integration --test remote_tool_live -- --ignored        # 期望 2 passed
cargo test --locked -p wf-tools --test remote_tool_live -- --ignored             # 期望 2 passed

# Layer-0 回归
cargo test --locked -p wf-integration -p wf-config -p wf-tools                   # 期望 0 failed
```

## 9. 已知差异与未覆盖项

- 远端 `write_file` 默认不建父目录（见第 5 节注）：契约差异，非缺陷；代理层已对齐，显式模式依赖参数声明。
- 测试桩在不同 shell 下行为不同：`echo` 内联转义在 bash/dash 下展开规则不同，桩输出一律用定界 heredoc 书写，不依赖回显转义。
- 未覆盖：守护进程连接复用在高并发下的行为、多连接并存、远端根越界在组合工具中的表现、整机模型回路（Layer-4）。
