# 部署

noa-server 的部署形态：单二进制 + 单 redb 数据库 + systemd 单元。生产实例由 malkuth
监管。

## 部署三件套

1. **产物**：`cargo build --release --locked --bin noa-server` 的产物拷贝到部署路径
   （原子替换：先写 `<bin>.new` 再 rename），双侧 sha256 核对；
2. **health 重试**：启动后轮询 `/api/v1/*`（401 = 进程活且鉴权工作）；
3. **回滚**：保留上一版产物路径，`mv` 回退 + 重启。

## 环境变量（A 类引导配置 → 0600 env 文件）

| 变量 | 说明 |
|---|---|
| `NOA_API_TOKEN` | 引导 admin token；**空/全空白拒绝启动** |
| `NOA_MIRROR_ENABLED` | 镜像调度开关 |
| `NOA_MIRROR_INTERVAL_SECS` | 波次间隔（默认 900） |
| `NOA_MIRROR_SCRATCH_DIR` | scratch 根目录（如 `/var/lib/noa/mirror-cache`） |
| `NOA_MIRROR_GH_TOKEN` | 回流 / canary 的 GitHub 写凭据（token_env 默认名） |
| `NOA_MIRROR_GH_TOKEN_ENV` | 覆盖凭据的环境变量名（默认即上者） |
| `AUTH_RELAY_ISSUER` | **登录门（relay）。** 中央登录站（家族的转接源）。设置任一 `AUTH_RELAY_*` 即把控制台从 token 卡切换为中央登录卡。
| `AUTH_RELAY_CLIENT_ID` | 本实例在转接源登记的客户端 id |
| `AUTH_RELAY_CLIENT_SECRET` | 可选；缺省 = 公共客户端（则 PKCE 是唯一的证明） |
| `AUTH_RELAY_REDIRECT_URL` | 转接源把浏览器送回的控制台落地页；其路径必须以 `/callback` 结尾（noa 控制台监听 `/oauth/callback`） |
| `AUTH_RELAY_AUTHORIZE_URL` / `_TOKEN_URL` / `_USERINFO_URL` | **必填**：noa 不做 OIDC discovery——authorize 与 token 端点必须显式给出，否则服务器拒绝启动 |
| `AUTH_RELAY_SCOPES` | 空格分隔，默认 `openid profile email` |
| `AUTH_RELAY_RETURN_PARAM` | 默认 `return_to` |
| `AUTH_RELAY_RETURN_ORIGINS` | 逗号分隔的精确源，返回地址只可指向其中之一；不可为空 |
| `NOA_AUTH_RELAY_DEFAULT_ROLE` | 用户表非空时新 relay 身份取得的角色（`admin`\|`operator`\|`reader`，默认 `reader`）；空表上的第一位 relay 用户引导为 `admin` |

凭据只进部署面（0600 env / systemd LoadCredential），永不进 DB、git 树或文档。

## 登录门（relay / token）

控制台的登录门有两种形态，由**服务端**决定并通过 `GET /api/auth/methods`（未鉴权——浏览器必须先知道门再持有凭据）发布 kirino 的 `LoginPolicy`：

- **token**（未设置 `AUTH_RELAY_*`）：控制台自带的连接卡——服务器地址 + 管理员签发的 token（`users.create`）。文档为 `local`，带密码频道。
- **relay**（设置了 `AUTH_RELAY_*`）：家族的中央登录卡——hikari `HkLoginFlow` 上仅一行「Celestia」，与 a.celestia.world 及其它 relay 控制台完全一致。文档为 `relay`（`password: false`、无 methods、`relay: { entry, return_param }`）。

relay 浏览器回合：点击把浏览器送到服务端自己的入口 `GET /api/auth/relay/begin?return_to=<控制台路径>`（只接受同源路径），服务端寄存一次性 `state` + PKCE S256 verifier + nonce、用 HttpOnly `noa_oauth_flow` cookie 把本次尝试绑定到本浏览器，并重定向到中央站的 authorize 端点。中央站把浏览器送回控制台的 SPA 落地路由 `GET /oauth/callback?code=…&state=…`（`AUTH_RELAY_REDIRECT_URL`；静态前门以 bundle 应答）。该页以 fetch 调用 API 面 `GET /api/auth/relay/callback`（绑定 cookie 随行），后者花掉 state、比对绑定、换码并读取身份——全部是 kirino 的协议核，没有任何手写——再按 relay 担保的邮箱本地部分映射到用户行，答以签发的注册表 token 与落地路径。

- 三条路由与 `/api/health` 一样挂在 bearer 层**之外**；其余所有路由保持 bearer 墙。`/api/health` 以 `"auth": "relay" | "token"` 报告姿态。
- **角色**：空用户表上的第一位 relay 身份引导为 `admin`；之后每位取 `NOA_AUTH_RELAY_DEFAULT_ROLE`（默认 `reader`）。既有行在重复登录时保留角色（token 轮换）。`NOA_API_TOKEN` 仍是机器凭据。
- **不完整**的 relay 配置是启动错误并点名变量——绝不悄悄退回 token 卡。
- 静态前门须以控制台 bundle 应答 `/oauth/callback`（nginx vhost 的 SPA fallback 已如此），并把 `/api/` 反代到 noa-server；绑定 cookie 需要代理传入 `X-Forwarded-Proto: https` 才会带 `Secure`。

## Content-Security-Policy

控制台在骨架里带一份 CSP 基线（`packages/webui/index.html` 的 `<meta http-equiv>`，由 `src/csp.test.ts` 钉住）：

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'
```

- 控制台**只有同源**（自己的 `/assets`、`/api`（REST 与 WebSocket）、favicon），所以每条指令都是 `'self'`；构建产物没有内联 script/style 块，`script-src` 可以是严格的。
- `style-src` 保留 `'unsafe-inline'`，为了三处从脚本设置 `style` 属性的标签色块（`LabelCreateForm`、`LabelsView`、`MrLabels`）；它是策略里唯一的 `unsafe-`。
- `connect-src 'self'` 覆盖同源 WebSocket 拨号（CSP3 对 `ws:`/`wss:` 按方案升级后的 self origin 匹配）。

**头部一半（部署侧）。** meta 标签不能承载 `frame-ancestors`（且忽略 `report-uri`/`sandbox`），所以控制台前的反向代理加完整响应头——meta 作为任何忘了配头的部署的基线保留。daemon nginx vhost（服务静态 bundle 的 `location /`）：

```nginx
# 在服务控制台的 server 块里、仅静态 location（/api/ 的 proxy_pass location 是服务器自己的回答，不需要 CSP）：
add_header Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'" always;
add_header X-Content-Type-Options "nosniff" always;
add_header Referrer-Policy "strict-origin-when-cross-origin" always;
```

`nginx -t && nginx -s reload`；然后在浏览器打开 `https://noa.celestia.world/`：登录卡有样式地渲染、DevTools 控制台没有 "Refused to …"、登录后落到仪表盘（RPC WebSocket 升级成功——`connect-src` 通过）、文档不可被嵌框（`frame-ancestors`）。回滚：删掉两行 `add_header` 并 reload；meta 基线仍在 bundle 里。

## systemd 单元

```ini
[Service]
EnvironmentFile=/etc/noa/noa-server.env
ExecStart=/usr/local/bin/noa-server --host 0.0.0.0 --port 3016
Restart=on-failure
```

- 监听 `0.0.0.0`（家族节点惯例：全路由 bearer + 可写角色执法，暴露面安全）；
- 改 env 后 `systemctl daemon-reload && systemctl restart`；验证
  `tr '\0' '\n' < /proc/$MAINPID/environ` 含新键；
- 生产实例由 malkuth 监管（改动部署路径前先走认领独占）。

## 端口与域名

端口分配见 workspace 账本（`_ledger/ports-and-domains.md`）；生产实例 3016，nginx
前门在其上做 TLS 终结。

## 多实例

redb 是单文件库——一个实例一个库文件。多实例 = 多目录多端口（如 `chest-demo` 与
生产 chest 的双实例模式）；跨实例配置搬运走 RPC import / export，不拷配置文件。

## 备份与恢复

服务端全部状态 = redb 文件 + scratch 目录 + env（凭据**刻意排除**——恢复凭据是重配不是拷贝）。

```bash
# 导出（admin；运行中即可——写锁持拷保证一致性）
curl -X POST -H "Authorization: Bearer $ADMIN" -H "Content-Type: application/json" \
  -d '{"out": "/srv/noa-backup/nightly"}' \
  http://127.0.0.1:3016/api/v1/admin/export

# 产物：noa.redb（一致快照）+ {job}.bundle（每仓可克隆单文件）+ manifest.json（sha256）

# 恢复（离线——先恢复再起库）
noa-server --db-path /new/noa.redb --import-state /srv/noa-backup/nightly --port 3016
```

恢复会先校验全部产物 sha256（半损备份一个文件都不落位），已有 scratch 保留（可能领先，下一波对账）。**验收 = 恢复演练**：导出 → 异机恢复 → 起服 → jobs/仓目录/波次明细对账。建议 systemd timer 定时导出。

## 部署后核验

```bash
# 鉴权与就绪
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3016/api/v1/prs   # 期望 401
# 镜像波次
curl -X POST -H "Authorization: Bearer $T" -H "Content-Type: application/json" \
  -d '{"job":"noa"}' http://127.0.0.1:3016/api/v1/mirror/run               # 期望 202
```

镜像细节与回流语义见[镜像与回流](../guide/mirror.md)。