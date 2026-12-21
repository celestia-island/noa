# HTTP API 参考

基址：`http://<host>:<port>/api/v1`。全部端点要求 bearer 认证（`Authorization: Bearer
<token>`）；未认证 401 + Basic challenge。角色执法：reader 的写请求 403；`/users` 非
GET 仅 admin。

错误形状统一为 `{"error": "..."}`；分页内联（`?limit=` 1..=1000、`?offset=`）。

## repos — 仓库目录

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/repos` | 列出 catalog |
| POST | `/repos` | 注册（`name` 必填，形状同镜像 job 名） |
| GET | `/repos/{name}` | 单个 |
| DELETE | `/repos/{name}` | 删除（镜像 job 存活或 open PR 时 409） |
| GET | `/repos/{name}/prs` | 仓作用域 PR 列表 |
| POST/GET | `/repos/{name}/runs` | CI 运行记录（见 [CI 运行记录](../guide/ci-runs.md)） |

## prs — 拉取请求

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/prs?state=&base=&repo=&limit=&offset=` | 全局列表（`state` ∈ open/closed/merged） |
| POST | `/prs` | 创建（title、repo、base、head 等） |
| GET | `/prs/{number}` | 单个 |
| POST | `/prs/{number}/merge` | 合并（squash/快进；冲突 409 带冲突清单） |

仓作用域变体：`GET /repos/{name}/prs`——路径决定仓，`?repo=` 过滤与之矛盾时 400。

## users — 用户与角色（admin）

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/users` | 列表（admin） |
| POST | `/users` | 创建/更新（同名 = 轮换 token 或改角色；`created_us` 保留） |
| GET | `/users/{name}` | 单个（admin） |
| DELETE | `/users/{name}` | 删除（admin，不可逆） |

角色：`admin`（全部）/ `operator`（读写）/ `reader`（只读）。字段与校验见
[权限与用户](../guide/rbac.md)。

## mirror — 镜像任务

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/mirror/jobs` | 列出全部任务（含 `last_status` / `last_lane` / `last_detail`） |
| POST | `/mirror/jobs` | 创建 / 更新（同名校验全量重置） |
| DELETE | `/mirror/jobs/{name}` | 删除任务 |
| POST | `/mirror/run` | 手动触发（body `{"job":"<name>"}`，202 异步执行） |

字段、校验与车道语义见[镜像与回流](../guide/mirror.md)。

## git-http — 智能协议

`/git/{repo}/*`：clone/fetch（upload-pack）与 push（receive-pack）。认证、行为细节与
边界见 [git-http 协议](../guide/git-http.md)。

## rpc — PLANA 服务面（控制台车道）

`/api/rpc`：一条路径同时接受 **WebSocket 升级**与 **HTTP POST 回退**，封包是 PLANA
服务面（`plana` 的 JSON-RPC 2.0 方言；本车道跑 **dual** 线模式：老形状与 `kind` 帧都收，
对声明了 `kind` 的对端才发 `kind` 帧；`PLANA_RPC_WIRE_MODE` 可改为 `legacy`/`strict`，但配错的
值会让服务**拒绝启动**而不是回落默认）。`op` 延迟通道与事件总线**尚未**挂载——方法表里
没有会延迟的调用）。方法与下表一一回放 REST 的业务实现——两辆车，一套逻辑。

**鉴权**：两种承载等价——`Authorization: Bearer <token>`（CLI / POST）或 `?token=<token>`
（浏览器 WebSocket 唯一可用的承载）。bootstrap token 与用户 token 走同一条判定（常量时间），
失败按 `-32005` 返回；限流与 REST 共用同一把尺子——键 = 服务端观测到的对端地址（有
`ConnectInfo` 时），否则才信代理头，所以换 `X-Forwarded-For` 换不来新额度。⚠️ `?token=` 会
出现在反代的 `$request` 日志里：边缘 vhost 对 `/api/rpc` 须改用不含 query 的日志格式。

**按方法的能力表**（未知方法名一律按 admin 兜底 = 失败即关闭；`github.token` 与
`admin.export` 刻意**不**暴露：前者会签发活的 GitHub 凭据，后者的延迟操作 UX 未定）：

| 方法 | 对应 REST | 能力 |
|---|---|---|
| `system.health` | `GET /api/health` | read |
| `repos.list` / `repos.get` | `GET /api/v1/repos[/{name}]` | read |
| `repos.register` | `POST /api/v1/repos` | write |
| `prs.list` / `prs.get` | `GET /api/v1/prs[/{n}]` | read |
| `prs.create` / `prs.merge` / `prs.close` | `POST /api/v1/prs`、`/merge`、`/close` | write |
| `snapshots.list` / `workspaces.list` | `GET /api/v1/snapshots`、`/workspaces` | read |
| `runs.list` | `GET /api/v1/repos/{name}/runs` | read |
| `mirror.jobs.list` | `GET /api/v1/mirror/jobs` | read |
| `github.config` | `GET /api/v1/github/config` | read |
| `github.installations` | `GET /api/v1/github/installations` | read |
| `users.list` | `GET /api/v1/users` | **admin** |

参数一律是**一个具名 JSON 对象**（`null`/`{}` = 无参），结果就是对应 REST 响应的 JSON 体；
例如 `repos.list` 返回 `{"repos": [...]}`。

**类型契约**：控制台消费的线类型由 Rust 侧单一声明——`#[derive(TS)]` 在 `cargo test` 时导出到
`packages/webui/src/bindings/`（每类型一文件）。改了 Rust 结构而不提交生成的 TS，CI 会红。

**探针**：`GET /api/health` 不需鉴权（服务面把探针豁免于 RPC/鉴权之外），返回
`{"status":"ok","service":"noa-server","version":"…","auth":"token|unconfigured"}`，
供负载均衡与客户端轮询层使用。

## 通用约定

- 所有列表端点的 `limit` 缺省 50、上限 1000（`limit=0` → 400）；
- 分页参数**内联**在查询字符串（无嵌套包裹对象）；
- 服务端自定义字段（如 `number`、`started_us`）由服务端赋值，客户端提供值被覆写；
- 错误不泄露内部细节（`internal server error` 常量形状），细节进服务端日志。
