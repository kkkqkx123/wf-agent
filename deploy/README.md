# deploy/ — 部署机制（从不参与加载）

本目录回答"生产配置如何到达真实路径"，本身永不参与配置加载。
当前实际没有任何生产真文件，全部仍是演示；
真文件后续在目标机器上由本目录的机制渲染，绝不提交进仓库。

## 目录结构

```
deploy/
├── scripts/
│   ├── render-config.sh      # 目标机按层渲染配置（managed/settings/project）
│   ├── bootstrap-dev.sh      # 开发自举渲染
│   ├── fetch-package.sh      # 下载版本化产物包（基地址为占位符，见下）
│   ├── fetch-components.sh   # 安装可选运行时组件（code-context / ssh-wrapper）
│   ├── install-server.sh     # 服务端一键安装（root：用户/目录/产物/配置/单元）
│   ├── install-cli.sh        # CLI 安装（普通用户：仅二进制落位）
│   ├── build-frontend.sh     # 构建前端静态包到 apps/web-app/build/
│   ├── package-single.sh     # 组装单机包到 dist/wf-single/（单个二进制加 web/）
│   ├── uninstall-server.sh   # 服务端卸载（默认保留数据与配置）
│   └── service-status.sh     # 服务状态诊断
├── systemd/                  # 系统服务与个人单元模板（@@占位符，安装期渲染）
├── nginx/                    # nginx 反代站点模板（WEB_MODE=nginx 时渲染，手改）
├── env/                      # 环境文件模板（0600，密钥只留空键）
├── templates/                # 生成目录：sync-deploy.sh 单向同步，评审但不手改
├── packaging/                # 系统包（deb/rpm）打包配置与维护钩子
│   ├── debian/control        # DEB 包元数据（版本由 gen_metadata.sh 同步）
│   ├── gen_metadata.sh       # 从 workspace 版本同步包版本号
│   ├── postinst/prerm/postrm # DEB 安装后/卸载前/卸载后钩子
│   └── rpm/wf-agent.spec     # RPM spec（含 systemd scriptlet）
└── windows/                  # 暂无。NSSM 方案待产品确认需要后移植。
```

## 职责边界

- `config-examples/`：值长什么样（唯一的值来源）。
- `deploy/`：值如何到达真实路径（脚本、服务单元、渲染模板、占位目录）。
- 真实路径：`/etc/wf` 或显式设置目录（托管/共享服务）、`~/.config/wf`
  或 `~/.wf`（个人自用）、业务仓库 `.wf/`（项目增量）。
- 代码默认值：以上全缺席时的底线（开发 Development、生产 Production
  两套环境默认，见 `wf-config::processor::infrastructure`）。

## 落位布局

- `deploy/templates/`：由 `scripts/sync-deploy.sh` 从 `config-examples/`、
  `.wf/`、`.wf-user/` 单向同步生成，可评审、不可手改。模板只含加载器
  会读的 live 家族与可导入的种子家族，不含其他目录。发布包构建会先运行
  `scripts/sync-deploy.sh --check`，模板漂移即失败；改动源配置后须先同步再提交。
- `deploy/scripts/render-config.sh`：目标机按层渲染
 （`--to managed|settings|project`），部署期占位符用 `@@NAME@@`，
  `${VAR}` 一律透传给进程启动时展开；环境文件 `0600`。
  各层覆盖与加载器的对应关系：
  `managed` 渲染运维 live 层（`infrastructure/`、`server/`、
  `config.toml`、`mcp/skill-settings.json`、`llm-auth`）到托管目录，
  该目录即服务的 `settings_dir`；`settings` 渲染同样的 live 家族另加
  `llm-profiles/llm-providers/` 种子到个人设置目录；`project` 整体渲染
  `templates/project/` 到 `.wf/`（含各资源索引家族的导入起点，加载器
  在此只自动读 `mcp.json/skills.json`），`infrastructure/server` 覆盖
  仅随 `--with-project-overrides` 进入项目。
- Live 与种子的界限：网域九文件、传输五文件（含 `backends.toml`）、`config.toml`、
  `mcp/skill-settings`、`llm-auth` 由加载器自动读，是 live 配置；
  `llm-profiles/llm-providers` 与各资源索引家族（`workflows`、
  `agent-loops`、`node-templates`、`prompt-templates`、`scripts`）只做
  `import` 起点，网关与注册表的来源是 API 与存储，启动时不扫描它们。
- `deploy/scripts/bootstrap-dev.sh`：开发自举渲染（开发环境默认不足时补齐）。
- `deploy/systemd/`：系统服务与个人单元模板。单单元服务全部业务目录：
  每个工作区请求自带目录（`x-wf-directory` 请求头或 `directory` 查询参数），
  服务端不存在默认工作区，无目录的工作区请求直接失败，绝不静默绑定。
  `WorkingDirectory` 取中性位置、不承载数据语义；`--config` 只选项目层
  配置来源，从不是操作默认。`EnvironmentFile` 给密钥与路径锚定，
  显式传参，不写死任何业务路径。
- `deploy/env/wf-server.env.template`：环境文件模板。`WF_USER_GIT_ENABLED`
  是工作区域总开关（默认开，关则全部工作区路由显式拒绝），
  `WF_STORAGE_SQLITE_DB_PATH` 钉死单全局库位置（相对路径在服务语境下无定义），
  `WF_LOG_LEVEL` 与 `WF_LOG_FORMAT` 覆盖日志级别和格式，留空按未设置处理；
  日志固定写 stderr，由 systemd journal 捕获
  （`journalctl -u wf-server`），应用不写文件日志、不配置轮转，
  `WF_DIRECTORY_ROOTS` 列出可被显式请求的目录根（为空则允许任何已校验目录），
  `WF_SERVER_STATIC_DIR` 等静态变量留空即 API 纯接口模式（单机部署由单元显式
  传 `--static-dir`，单机包由示例配置传目录；nginx 部署后端保持留空，
  页面由 nginx 提供）；
  密钥只留空键、不带值。
- `deploy/nginx/`：可选的反代边缘层（手改模板，非同步生成）。
  `WEB_MODE=nginx` 时 `install-server.sh` 把它渲染到 `NGINX_SITE`，
  后端保持 API 纯接口模式，nginx 提供页面并按路径代理 API 面。

## 服务端安装（install-server.sh，root 运行）

流程：可选下载 → 产物移动 → 托管配置渲染 → 路径锚定 → 组件安装（可选）→ 单元安装。

1. 建系统用户/组 `wf`（shell 为 nologin，家目录在数据目录）。
2. 建目录 `/etc/wf`、`/var/lib/wf`，属主 `wf:wf`，`0750`；umask 027。
3. 装二进制：`wf-server` 必装；`INSTALL_CLI=yes` 时连带 `wf`、`wf-mini`、
   `wf-headless`、`wf-debug`。来源按 `BIN_SRC_DIR` → `./bin` →
   仓库 `target/release` → 当前目录 → 已安装路径查找；`FETCH=yes` 时先经
   `fetch-package.sh` 下载。`START_SERVICE=yes` 时缺失直接失败，否则仅警告。
4. 装前端：`INSTALL_WEB=yes`（默认）时把 `apps/web-app/build` 装到
   `STATIC_DIR`（默认 `/usr/share/wf/web`）。`WEB_MODE=single`（默认）时
   在单元追加 `--static-dir`（页面与接口同端口）；`WEB_MODE=nginx` 时
   该目录改为 nginx 站点根，后端保持 API 纯接口模式（单元不带
   `--static-dir`），并把 `deploy/nginx/wf-agent.conf.template` 渲染到
   `NGINX_SITE`（默认 `/etc/nginx/sites-available/wf-agent`，存在
   `sites-enabled` 时自动软链），随后 `nginx -t` 校验；缺失则不接线仅警告。
5. 渲染托管配置：调用 `render-config.sh --to managed`；仅新建的环境文件
   写入路径锚定（库路径→数据目录），密钥留空待运维填写，
   已存在文件一律不动。
6. 渲染并安装单元到 `/etc/systemd/system/wf-server.service`：替换托管目录
   与二进制路径；`PROJECT_ROOT` 为空时去掉 `--config` 参数（保持无默认
   工作区语义）；数据目录追加进读写路径；`daemon-reload`。
7. 按 `ENABLE_SERVICE`/`START_SERVICE` 决定自启与启动（默认都不做）。

可用环境变量覆盖默认行为：

| 变量 | 默认 | 说明 |
|---|---|---|
| `PREFIX` | `/usr/local` | 二进制安装前缀（单元路径同步渲染，改前缀无需手改单元） |
| `CONFIG_DIR` / `DATA_DIR` | `/etc/wf`、`/var/lib/wf` | 托管配置/数据目录 |
| `STATIC_DIR` | `/usr/share/wf/web` | 前端静态目录安装位置 |
| `PROJECT_ROOT` | 空 | 项目层配置来源；为空则单元不带 `--config` |
| `SERVICE_USER` / `SERVICE_GROUP` | `wf` | 服务运行账户 |
| `FETCH` / `PACKAGE_VERSION` / `BIN_SRC_DIR` | `no` | `yes` 时先下载；版本默认读 workspace；或直接指定产物目录 |
| `FETCH_COMPONENTS` / `COMPONENT_VERSIONS` / `COMPONENTS_ROOT` / `COMPONENT_BASE_URL` | `no` / 空 / `$DATA_DIR/components` / 空 | 是否顺带安装运行时组件；`id=version[,id=version]`；仓储根；发布主机 |
| `INSTALL_CLI` / `INSTALL_WEB` | `no` / `yes` | 是否连带 CLI 二进制 / 前端静态目录 |
| `WEB_MODE` | `single` | 部署模式：`single` 页面与接口同端口；`nginx` nginx 托管页面并反代 API（多租户可选） |
| `NGINX_SITE` | `/etc/nginx/sites-available/wf-agent` | nginx 模式渲染的站点路径 |
| `SERVER_NAME` / `NGINX_LISTEN` / `API_UPSTREAM` | `_` / `80` / `127.0.0.1:3000` | nginx 模式的站点名 / 监听端口 / 后端地址（后端保持回环绑定） |
| `SKIP_CONFIG` / `SKIP_UNIT` | `no` | 跳过配置渲染 / 单元安装 |
| `ENABLE_SERVICE` / `START_SERVICE` | `no` | `yes` 开机自启 / 安装后启动 |

## CLI 安装（install-cli.sh，普通用户运行）

只把四个 CLI 二进制落位到 `$PREFIX/bin`（默认 `$HOME/.local`），
不碰服务与系统目录。产物来源与服务端一致（`FETCH=yes` 或本地目录）。
个人设置与项目增量仍用 `render-config.sh --to settings/project` 处理，
本脚本不管配置。

## 包下载（fetch-package.sh）

下载地址尚未确认，`WF_PACKAGE_BASE_URL` 现为占位符
（`https://packages.example.com/wf-agent`），确认后覆盖该变量或传
`--base-url` 即可，产物布局契约不变：按模块分服务端包
（含 `wf-server` 与 `web/`）与 CLI 包（含四个 CLI 二进制），
配套同名 `.sha256` 校验文件。校验严格默认：有校验文件必须通过；
缺校验文件直接失败，仅 `--allow-missing-checksum` 可显式绕过并告警。
版本默认从根 `Cargo.toml` 的 workspace 版本读取。

## 组件安装（fetch-components.sh）

运行时会有两个外部可执行文件按需拉起：`code-context`（托管 CCE 服务）
与 `ssh-wrapper`（远端工具 CLI）。它们不随 `wf-agent` 发行包捆绑，而是装进
一个**组件仓储**，由运行时按绝对路径解析：

```
<root>/<component>/current.json                  {"version":"X"}
<root>/<component>/<version>/bin/<exe>
<root>/<component>/<version>/install.json        id/version/target/binary/sha256
```

默认根是 `$XDG_DATA_HOME/wf/components`（无该变量时
`~/.local/share/wf/components`）；服务部署把它钉在 `$DATA_DIR/components`
（单元已拥有该目录，无需改 systemd 单元）。**一台机器一个仓储**：多个工作区
共享同一份可执行文件，索引数据仍在各自的 `{project_root}/.wf/code-context`。

制品走项目 release 页的公开资产，无需鉴权：
`<host>/<owner>/<repo>/releases/download/v<version>/<component>-<version>-<os>-<arch>.tar.gz`
与同名 `.sha256`。`WF_COMPONENT_BASE_URL` 默认 `https://github.com`，镜像
保持同样的路径布局即可。

```shell
# 在线安装（默认校验 .sha256，缺失即失败）
sudo ./deploy/scripts/fetch-components.sh --component code-context --version 0.1.0 \
    --root /var/lib/wf/components

# 镜像或离线目录（file:// 与在线同布局；扁平制品目录用 --from-dir）
sudo ./deploy/scripts/fetch-components.sh --component all --version 0.5.0 \
    --root /var/lib/wf/components --from-dir ./dist/components

# 查看、回退、清理
./deploy/scripts/fetch-components.sh --list --root /var/lib/wf/components
./deploy/scripts/fetch-components.sh --component code-context --gc --root /var/lib/wf/components
```

`install-server.sh` 可用 `FETCH_COMPONENTS=yes` 加
`COMPONENT_VERSIONS=code-context=0.1.0,ssh-wrapper=0.5.0` 一次装好；不装也能
启动，运行时按配置决定是否允许缺失时自行下载（`auto_install` +
`component_version`）。

升级与回退只动指针：新版本装进新目录后重写 `current.json`，运行中的旧进程
不受影响（Unix 上旧 inode 仍然有效），下次启动生效；回退把指针指回上一版，
无需重新下载。`--uninstall` 拒绝删除当前版本，`--gc` 保留当前版与上一版。

注意：组件目录若挂在 `noexec` 的文件系统上则无法执行；这是部署约束，脚本
不会替你改挂载选项。

## 单机包（package-single.sh，无需 root）

面向单机试用与演示：单个 `wf-server` 可执行文件加一个 `web/` 静态目录，
页面与接口同端口，无反向代理。服务端安装（systemd）不受影响，两者分工：
单机包只跑本机回环，系统服务仍走 `install-server.sh`。

```shell
# 组装单机包：dist/wf-single/{wf-server,web/,settings/,run-single.sh}
./deploy/scripts/package-single.sh

# 启动单机包（页面与接口同端口）
./dist/wf-single/run-single.sh
# 打开 http://127.0.0.1:3000/，接口健康检查 curl http://127.0.0.1:3000/api/v1/info
```

单机包要求后端静态托管（`server.toml` 的 `static_dir` 等字段与同名
`WF_SERVER_STATIC_*` 环境变量，相对目录相对可执行文件解析，缺目录或
缺回退页直接拒绝启动）。需要反向代理分开部署时，不组单机包，走
`WEB_MODE=nginx` 的服务端安装（见下节）。前端单独构建：
`deploy/scripts/build-frontend.sh`（`--skip-install` 跳过依赖安装，
`--preview` 构建预览桩包；`--api-base-url URL` 仅分域部署时 baked API
源，同源 nginx 代理保持默认即可）。

## 反向代理部署（WEB_MODE=nginx，多租户可选）

nginx 提供全部页面，后端只跑回环 API。同源代理是推荐形态：前端无需
重构建（`VITE_API_BASE_URL` 保持默认 `location.origin`），CORS 无需放行。

```shell
# 单站点：页面由 nginx 提供，/api、/health、/system/*、/metrics 代理到回环后端
sudo WEB_MODE=nginx SERVER_NAME=wf.example.com \
  ./deploy/scripts/install-server.sh
sudo nginx -t && sudo systemctl reload nginx
```

强租户隔离：每租户一后端进程（各自回环端口、各自 `allowed_roots`、
库与 API 密钥），nginx 按 `server_name` 分流（模板底部有双租户示例）：
租户 A `127.0.0.1:3001` + `tenant-a.example.com`，租户 B
`127.0.0.1:3002` + `tenant-b.example.com`，各跑一次 `install-server.sh`
（`SERVICE_NAME`、`CONFIG_DIR`、`DATA_DIR`、`API_UPSTREAM`、`SERVER_NAME`
分别命名）即可。弱隔离备选：单后端进程多目录（`x-wf-directory` 头区分），
无需额外 nginx 配置，但任一 key 可达全部允许根。

分域部署（页面与 API 不同域名）才需要重构建前端并收紧 CORS：

```shell
./deploy/scripts/build-frontend.sh --api-base-url https://api.example.com
# 并把 cors.toml 的 allowed_origins 收敛到页面域名，AUTH_ENABLED=yes
```

注意：nginx 后的后端看不到直连 IP，限流/日志按 `X-Forwarded-For` 识别；
后端 `WF_SERVER_BIND_ADDR` 保持回环，不要对外暴露。

## 卸载与诊断

- `uninstall-server.sh`（root）：停服务、disable、删单元文件并
  `daemon-reload`。默认保留数据与配置；`PURGE_CONFIG=yes` 删托管目录，
  `PURGE_DATA=yes` 删数据与日志目录。二进制永不自动删除。
- `service-status.sh`：输出单元状态、enable/active 状态与最近 journal 日志。

## 打包

**版本单一来源**：包版本号来自根 `Cargo.toml` 的 `[workspace.package].version`，
由 `gen_metadata.sh` 同步写入 `debian/control` 与 `wf-agent.spec`，不要手工编辑。

**DEB**：包名 `wf-agent`，依赖 `libc6`、`systemd`。托管配置树是安装期
渲染生成的，不属于 dpkg 追踪文件，故不声明 conffile：`postinst` 仅在
`/etc/wf` 缺席时调用随包附带的渲染脚本生成，升级永不覆盖；
`prerm` 卸载前停止并 disable 服务；`postrm` 仅在 `purge` 时删除
数据与配置目录（`remove` 保留）。

**RPM**：`%pre` 创建用户/组与目录；`%post/%preun/%postun` 使用 systemd 宏；
首次安装（`$1 = 1`）渲染托管配置；仅完全擦除（`$1 = 0`）时删除数据与配置。
路径使用 RPM 宏（`%{_bindir}`、`%{_unitdir}`）。打包文件：五个二进制、
单元文件、`/usr/share/wf/web`、`/usr/share/wf/deploy`（模板与渲染脚本）、
数据/日志/托管目录（`%dir`）。

## 快速开始

```shell
# 构建
cargo build --release
npm --prefix apps/web-app run build

# 服务端：安装服务（二进制在 ./bin 或 target/release 下）
sudo ./deploy/scripts/install-server.sh

# 服务端：下载包再安装（地址占位，确认后覆盖 WF_PACKAGE_BASE_URL）
sudo WF_PACKAGE_BASE_URL=https://packages.example.com/wf-agent \
  FETCH=yes ENABLE_SERVICE=yes START_SERVICE=yes \
  ./deploy/scripts/install-server.sh

# 服务端：nginx 托管页面（多租户可选，后端保持回环 API-only）
sudo WEB_MODE=nginx SERVER_NAME=wf.example.com \
  ./deploy/scripts/install-server.sh
sudo nginx -t && sudo systemctl reload nginx

# CLI：当前用户安装
./deploy/scripts/install-cli.sh

# 管理
sudo systemctl start wf-server
sudo systemctl status wf-server
sudo systemctl restart wf-server     # 配置变更后重启（热重载暂未实现）

# 诊断
./deploy/scripts/service-status.sh

# 卸载
sudo ./deploy/scripts/uninstall-server.sh
```

## 禁忌

- 无秘密、无渲染后的真实值进仓库。
- 不把某台机器的实际配置复制回仓库当"生产基线"。
- 服务单元按 principal 区分：系统服务指向托管目录与项目 `.wf/`，
  个人自用指向 XDG；绝不让共享服务读取 ambient 个人目录。
- 生产部署必须渲染全部网域文件或显式设置运行环境，
  否则回退到代码默认（开发环境默认指向 `./dev-storage` 等开发路径）。
