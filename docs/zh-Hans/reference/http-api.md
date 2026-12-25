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
| GET | `/prs?state=&base=&repo=&milestone=&assignee=&reviewer=&limit=&offset=` | 全局列表（`state` ∈ open/closed/merged；`milestone` / `assignee` 按存储的名称精确匹配，`reviewer` = 评审者名单包含该身份；空 = 不过滤） |
| POST | `/prs` | 创建（title、repo、base、head 等；可选 `milestone` = 目录里的里程碑名，可选 `assignee` / `reviewers` = 用户目录里的身份名——目录里没有、或把创建者自己列为评审者 → 400 点名，什么都不创建） |
| GET | `/prs/{number}` | 单个 |
| POST | `/prs/{number}/merge` | 合并（squash/快进；冲突 409 带冲突清单；评审闸未过 422） |

仓作用域变体：`GET /repos/{name}/prs`——路径决定仓，`?repo=` 过滤与之矛盾时 400。

**合并闸**：合并与 REST/RPC 两条车道共用同一个处理器。若 **base 工作区 head 快照树**里的
`.noa/policy.toml`（即合并真正落地的那个主干；不是 PR 自己的 head，作者无法在自己的分支上关掉闸）
声明了 `[merge] required_approvals = N`（N > 0），合并前要求**其他身份**的最新裁决为 `approved`
的数目 ≥ N，且没有任何 `changes_requested` 裁决；不满足则 422，错误体为
`{"error": "merge blocked: <首条原因> (<已批准> of <N> approvals, <K> change request[s])", "blocking": [<全部原因>]}`。
**裁决绑定 head**：一条 `approved` 只对**投出时** head 工作区顶端快照的树哈希有效——之后 push 让 head
前进，旧批准即 `stale`、不再计数（summary 用 `stale` 报出这一数量），必须在新 head 上重新批准；
`changes_requested` 则跨 head 始终是否决票，直到该评审者重新裁决（覆盖其旧行）为止。计数因此变小时，
原因串会写明 `head has moved: …`，控制台据此解释。
**自批不计**：排除的是记录的 `created_by`——创建时服务端按连接身份（REST 由中间件解析、
RPC 由 `ctx.auth` 取）盖上的名字，**永远覆盖**客户端在 body 里送的任何 `created_by`；body 里的
`author` 只是显示用的文本（控制台固定发 `"noa"`），不参与任何判定，所以自批无论 `author` 写什么
都不算批准也不算请求修改。
`required_approvals` 缺省 0 = 无闸（旧策略文件原样解析）。**base 策略读不出来（TOML 解析失败）
→ 422 `merge blocked: base policy is unreadable: …`（fail closed，绝不当成无闸）**；
head / base 工作区或快照缺失 → 404。策略只认 `.noa/policy.toml` 这一个确切路径，别处的
`policy.toml` 不会顶替它。
**落地策略不得变弱**：合并树算好、快照写入之前，服务端会从**合并后的树**再读一遍策略，
对 `[merge]` 里**每一条闸**逐项比较（`MergeRules::weakening_of`，穷举解构——以后新增闸漏比即编译失败）：
`required_approvals` 变小、或 `require_verify_claim` 由 true 变 false，都算变弱，422
`merge blocked: this merge would weaken .noa/policy.toml (required_approvals 1 -> 0)` / `(require_verify_claim true -> false)`；
合并结果读不出来同样 422。缺 `[merge]` 表与全默认表是**同一种闸状态**，删掉一段空表不算变弱。
base 本身没有 `[merge]` 时不存在“变弱”，PR 新增一条策略可以照常落地。
**策略形状只认一个**：两种存储形状（根条目 `root .noa/policy.toml` 与 `.noa` 树里的
`nested .noa/policy.toml`）**同时存在即拒绝**（即使内容相同）——否则下一次只改其中一种形状，就会让
之后每次合并都 422 且原因很难看出来。`.noa` 存在但不是树（符号链接、gitlink、普通 blob）同样拒绝，
绝不当作“没有策略”。
评论、裁决与评审讨论串只在 RPC 车道（见下文 `prs.comments.*` / `prs.review.*` / `prs.threads.*`），
且 PR 非 open（merged/closed）时拒绝写入（`-32602` "PR is not open"）；讨论串列表照常可读。

## users — 用户与角色（admin）

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/users` | 列表（admin） |
| POST | `/users` | 创建/更新（同名 = 轮换 token 或改角色；`created_us` 保留） |
| GET | `/users/{name}` | 单个（admin） |
| DELETE | `/users/{name}` | 删除（admin，不可逆）并**级联**：每一条把 TA 记为 `assignee` 的 PR 清掉该字段、每一份 `reviewers` 名单去掉 TA、删掉 TA 的全部评审裁决与评论、并清掉 TA 在评审讨论串里的帖子（根帖是 TA 的讨论串整体删除，TA 解决过的讨论串重新打开），与注册表删除在**同一个写事务**里 |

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
没有会延迟的调用）。方法表里有二十四个方法回放 REST 的业务实现——两辆车，一套逻辑（按方法而非位置区分：
见下表「对应 REST」列）；另有仓库引用的两个
只读派生（`repos.refs.list` / `repos.commits`，无 REST 对等端点）与七个只读的浏览/比较端点
（其中 `blob.get` / `tree.list` 有**形状不同**的 REST 对等端点，其余五个没有）直接读存储，见下文解析规则；
随后十一个是 PR 评审模型（评论、审批、评审讨论串的分页列表与单条读取、合并闸摘要与合并闸只读预览），同样没有 REST 对等端点，其写方法以**连接身份**为作者；
再后面六个是标签（目录、PR 归属与列表批量读），同样只在 RPC 车道；
接着六个是里程碑（目录、PR 的唯一里程碑与列表批量读）与四个人员方法（经办人与评审者），也只在 RPC 车道；
最后八个是 issue 追踪（issue 列表/详情、创建/更新、关闭/重开、评论与标签），同样只在 RPC 车道；
收尾的是一次搜遍全部可读语料的 `search.query`、读服务端活动日志的 `activity.events`，账号管理的两个 **admin** 写方法
（`users.create` / `users.delete`，回放 REST 用户路由背后的同一次注册表写入，让管理员不必为了页面缺的那一个写操作去走 REST 车道），
以及镜像任务管理的三个方法（`mirror.jobs.upsert`（write）、`mirror.jobs.delete`（**admin**）、`mirror.run`（write）——回放 REST 镜像路由的同一实现，
让 Mirror 页的创建、编辑、删除与手动运行不必走 REST 车道），
以及仓库目录的 **admin** 删除 `repos.delete`（回放 `DELETE /api/v1/repos/{name}` 的同一次守卫删除，让 Projects 页不必走 REST 车道），
以及备份导出的 **admin** 方法 `admin.export`（回放 `POST /api/v1/admin/export` 的同一次实时导出，让 Settings 页不必走 REST 车道），
以及把快照序列化进镜像暂存克隆的 `snapshots.export`（write：回放 `POST /api/v1/repos/{name}/snapshots/{id}/export` 的同一次导出，让快照详情页不必走 REST 车道），
以及解析正文交叉引用的 `refs.resolve`（read：合并请求与 issue 的编号空间彼此独立，服务端解析、控制台只链接解析得出的引用，见下）。

**鉴权**：同一凭据、两种承载——`Authorization: Bearer <token>`（CLI / 浏览器 HTTP POST），或 `?token=<token>`
（**仅** WebSocket 升级请求；浏览器 WebSocket 无法设头，这是它唯一可用的承载）。**普通 POST 带 `?token=` 一律按缺凭据拒绝**（`-32005`）：HTTP 车道从来用头，URL 里的 token 只会白白落进反代访问日志。bootstrap token 与用户 token 走同一条判定（常量时间），
失败按 `-32005` 返回；限流与 REST 共用同一把尺子——键 = 服务端观测到的对端地址（有
`ConnectInfo` 时），否则才信代理头，所以换 `X-Forwarded-For` 换不来新额度。⚠️ `?token=` 会
出现在反代的 `$request` 日志里：边缘 vhost 对 `/api/rpc` 须改用不含 query 的日志格式。

**按方法的能力表**（未知方法名一律按 admin 兜底 = 失败即关闭；`github.token` 刻意**不**
暴露：它会签发活的 GitHub 凭据，影响半径留在 HTTP 车道）：

| 方法 | 对应 REST | 能力 |
|---|---|---|
| `system.health` | `GET /api/health` | read |
| `repos.list` | `GET /api/v1/repos` | read |
| `repos.get` | `GET /api/v1/repos/{name}` | read |
| `repos.register` | `POST /api/v1/repos` | write |
| `repos.delete` | `DELETE /api/v1/repos/{name}` | **admin** |
| `repos.refs.list` | — | read |
| `repos.commits` | — | read |
| `prs.list` | `GET /api/v1/prs` | read |
| `prs.get` | `GET /api/v1/prs/{n}` | read |
| `prs.create` | `POST /api/v1/prs` | write |
| `prs.merge` | `POST /api/v1/prs/{n}/merge` | write |
| `prs.close` | `POST /api/v1/prs/{n}/close` | write |
| `snapshots.list` | `GET /api/v1/snapshots` | read |
| `workspaces.list` | `GET /api/v1/workspaces` | read |
| `runs.list` | `GET /api/v1/repos/{name}/runs` | read |
| `mirror.jobs.list` | `GET /api/v1/mirror/jobs` | read |
| `mirror.jobs.upsert` | `POST /api/v1/mirror/jobs` | write |
| `mirror.jobs.delete` | `DELETE /api/v1/mirror/jobs/{name}` | **admin** |
| `mirror.run` | `POST /api/v1/mirror/run` | write |
| `snapshots.export` | `POST /api/v1/repos/{name}/snapshots/{id}/export` | write |
| `github.config` | `GET /api/v1/github/config` | read |
| `github.installations` | `GET /api/v1/github/installations` | read |
| `users.list` | `GET /api/v1/users` | **admin** |
| `users.create` | `POST /api/v1/users` | **admin** |
| `users.delete` | `DELETE /api/v1/users/{name}` | **admin** |
| `me` | —（连接身份） | read |
| `snapshots.get` | — | read |
| `tree.list` | `GET /api/v1/tree/{hash}`（形状不同） | read |
| `blob.get` | `GET /api/v1/blob/{hash}`（形状不同） | read |
| `diff.pr` | — | read |
| `diff.snapshots` | — | read |
| `diff.file` | — | read |
| `prs.comments.list` | — | read |
| `prs.comments.create` | — | write |
| `prs.reviews.list` | — | read |
| `prs.review.submit` | — | write |
| `prs.review.summary` | —（合并闸的只读投影） | read |
| `prs.threads.list` | — | read |
| `prs.threads.get` | — | read |
| `prs.threads.create` | — | write |
| `prs.threads.reply` | — | write |
| `prs.threads.resolve` | — | write |
| `prs.mergeStatus` | —（合并闸的只读预览） | read |
| `labels.list` | — | read |
| `labels.create` | — | write |
| `labels.delete` | — | write |
| `prs.labels.list` | — | read |
| `prs.labels.bulk` | — | read |
| `prs.labels.set` | — | write |
| `milestones.list` | — | read |
| `milestones.create` | — | write |
| `milestones.update` | — | write |
| `milestones.delete` | — | write |
| `prs.milestone.set` | — | write |
| `prs.milestone.bulk` | — | read |
| `prs.assignee.set` | — | write |
| `prs.reviewers.set` | — | write |
| `prs.assignee.bulk` | — | read |
| `prs.reviewers.bulk` | — | read |
| `prs.update` | — | write |
| `issues.list` | — | read |
| `issues.get` | — | read |
| `issues.create` | — | write |
| `issues.update` | — | write |
| `issues.close` | — | write |
| `issues.reopen` | — | write |
| `issues.comments.create` | — | write |
| `issues.labels.set` | — | write |
| `search.query` | — | read |
| `activity.events` | — | read |
| `admin.export` | `POST /api/v1/admin/export` | **admin** |
| `refs.resolve` | — | read |

参数一律是**一个具名 JSON 对象**（`null`/`{}` = 无参）；回放 REST 的那二十四个方法里，十九个的结果就是对应 REST 响应的 JSON 体
（例如 `repos.list` 返回 `{"repos": [...]}`、`mirror.jobs.upsert` 返回保存后的 `MirrorJob`、`mirror.run` 返回 `{"started": true}`），
两个账号写方法（`users.create` / `users.delete`）回放同一次注册表写入、但带着 REST 答案装不下的字段，
`mirror.jobs.delete` 回放同一次删除、并在 REST 裸 204 之外带回 `repo_kept`，
`repos.delete` 回放同一次守卫删除、并在 REST 裸 204 之外带回 `{ deleted: true }`，
`admin.export` 回放同一次实时导出、并在 REST 的 manifest 之外带回解析后的 `out`；其余四十八个方法（仓库引用两个、浏览/比较七个、评审十一个、标签六个、里程碑六个、人员四个、请求编辑一个、issue 八个、搜索一个、活动日志一个、交叉引用一个）的形状见下。

浏览/比较七个只读端点的 REST 关系并不整齐：`me`、`snapshots.get`、`diff.pr`、`diff.snapshots`、`diff.file`
在 REST 车道没有对等端点；`blob.get` / `tree.list` 有对等端点（`GET /api/v1/blob/{hash}`、
`GET /api/v1/tree/{hash}`），但**形状不同**——REST 的树条目用大写 `kind` 且不带 `path`，
RPC 侧两者都多带字段。七个端点都直接读对象 / 快照 / 工作区 / PR 存储，解析规则就是契约：

- `me`：返回**连接身份**，且恰好是 `{ name, role }` 两个字段（bootstrap 或用户 token 解析出
  的身份）；不含 token、token 的哈希或任何其他字段——形状本身就是这条承诺的保证。
- `snapshots.get { id }`：返回快照记录（形状同 `snapshots.list` 的元素）；未知 id
  （含 `noa_empty` 哨兵）→ 带 `data.http_status = 404` 的 `-32602`。
- `tree.list { hash, path? }`：`hash` 是**树**哈希；`path` 逐段下钻，每段必须解析到
  `Tree` 条目（缺失、或路径中段是文件 → 404）；空的段被跳过，`/src`、`src//` 与 `src` 同等
  （walker 的长期宽松读法，`diff.file` 对这类写法的 404 是那条车道自己的前置规则，见下）。返回一层 `{ path, entries }`，
  `entries[]` 为 `{ name, kind, id, path }`；`path` 是自根的完整路径，按 name 排序；
  `kind` ∈ `blob|tree|executable|symlink|gitlink`。
- `blob.get { hash }`：返回 `{ hash, encoding: "base64", content, size }`；原始字节超过
  1 MiB 的 blob 在**读取前**就按存储长度拒绝（`-32602`，消息里给出上限）。这个 1 MiB 是
  **入站**帧上限（profile 的 `max_frame_bytes` 只约束客户端发来的帧），profile 没有出站上限；
  但 1 MiB 原始字节 base64 后约 1.33 MiB，一条这么大的回复已不适合控制面车道——控制面 blob
  保持小，大文件走 `GET /api/v1/blob/{hash}`；缺失 → 404。
- `diff.pr { number }`：按 PR 状态回答**不同的两对快照**，并在 `source` 里说明用的是哪对。
  `open` 时 `base` = PR 创建时钉住的 `base_snapshot`，`head` = `head` 工作区**当前** tip 的
  快照 id，`source = "head-tip"`；`merged` 且合并快照在库时回答**落地结果**：
  `base = merge_snapshot.parents[0]`（合并时的 base tip），`head = merge_snapshot` 本身，
  `source = "merge-snapshot"`——已合并 PR 的文件列表因此不会随 head 工作区继续前进而改变。
  已合并但 `merge_snapshot` 不在库（缺失 / 悬空 / 无父）时回退到 open 对，同样以
  `source = "head-tip"` 标注。两侧快照的树用 `diff_snapshots_recursive` 递归比较，
  `files[]` 为 `{ path, kind }`，`kind` ∈ `added|modified|deleted`，按 path 排序；结果还带
  `head_tree` = 该对快照 **head 侧**的树哈希（`merged` 且在库的合并快照时是合并快照的树，否则是
  head 工作区顶端快照的树；`noa_empty` 哨兵为空串）——与 `PrReview.head`、讨论串锚点 `head_tree`
  是同一个身份。head 工作区或任一侧快照缺失 → 点名缺口的 404。返回的 `base` / `head` 是**快照 id**，同一对可
  直接交给 `diff.snapshots` 复用；要读该快照的文件则先 `snapshots.get { id }` 取
  `tree_hash`，再 `tree.list { hash: tree_hash }`，其中 `entries[].id` 才是 `blob.get`
  要的 hash（快照 id 不是 tree / blob hash）。
- `diff.snapshots { base, head }`：同样的 `files[]`，没有 PR 包装（供分支 / 提交对比）。
- `diff.file { base, head, path }`：**一个文件的逐行 hunk**，供控制台在 Changes 页内联展开。`path` 是**从树根起的完整路径**：
  以 `/` 起头或含空段（`//`）的写法不是树路径 → 404（绝不回退成根下同名文件；这条前置规则只属于这条车道，
  `tree.list` 仍按 walker 的宽松读法处理，见上）；404 消息里回显的路径最多 256 个字符，更长时截断并加一个省略号
  `…`（共 257 个字符）。
  两侧各自把自己的树按 `path` 逐段走到文件所在目录再取 blob（与 `tree.list` 共用同一个 walker）；某一侧没有这个文件 =
  该侧空文本——新增文件全是 `addition`（`old_start` 为 0），删除文件全是 `deletion`（所以删除的文件也能在页内展开看到
  删掉了什么）；两侧都没有（含路径在两侧都是目录）→ 404。hunk 按 3 行上下文分组，编号同 unified diff 的 `@@` 头（1 起；
  空区间取前一行，即 git 的 `@@ -0,0 +1,N @@` 规则），`text` 不含换行符。返回
  `{ path, binary, truncated, hunks: [{ old_start, old_lines, new_start, new_lines, lines: [{ kind, text }] }] }`，
  `kind` ∈ `context|addition|deletion`。**二进制**：任一侧不是合法 UTF-8 或含 NUL，**或任一侧是 gitlink**（子模块条目的 id
  是提交而不是 blob，没有文本可比）→ `binary: true`、`hunks: []`；判定次序是"blob 超限 → gitlink → 文本"，所以
  子模块 + 超限答 `truncated` 而不是 `binary`。**上限是判决，不是半截内容**：任一侧 blob 超过 `MAX_RPC_BLOB_BYTES`
  （1 MiB，按存储长度在读取前判定、不读）、hunk 数超过 400、或全部 hunk 行数合计超过 20 000 → `truncated: true` 且
  `hunks: []`（不返回装得下的那部分）。**没有行数预检**：行数本身不是上限——60 000 行、120 KB、只改一行的文件照常给出
  那一条 hunk；行数只通过 hunk / 行上限起作用。行 diff 本身有 500 ms 期限（`similar` 的 deadline 机制，跑在线程池里）：
  **到期即判 `truncated: true` 且 `hunks: []`**——不服务 `similar` 到期后退化的那份整块替换（那不是完成的行 diff，
  也会让同一对文件在负载不同时给出不同结果）；期限之内完成的行 diff 才套 hunk / 行上限。**车道**：同一进程内最多同时跑
  4 个 `diff.file` 行 diff（`tokio::sync::Semaphore`）；一个调用等空闲名额超过 2 秒 → 同样 `truncated: true` 且
  `hunks: []`（复用"差异过大"的灰字降级，不新增错误类、不触发重试风暴）。两侧内容相同（都在 blob 上限内）→
  `hunks: []` 且两个标志皆为 false：相等的一对在拿车位之前就直接作答，既不等名额也不看期限，只做二进制判定。

仓库引用两个方法（无 REST 对等端点）直接读共享的 RefStore 与快照存储：仓库名即镜像 job 名，引用按固定前缀派生，
不需要额外登记。`mirror/<repo>/<branch>` 是分支（`<branch>` 可含斜杠，如 `feature/x`；前缀后既不以 `tags/` 也不以
`pr/` 开头的都是分支——镜像的 PR head `mirror/<repo>/pr/<N>` 不是分支），`mirror/<repo>/tags/<tag>` 是标签。`repos.refs.list { repo }` 返回
`{ repo, default_branch, branches: [{ name, snapshot, head_commit }], tags: [{ name, snapshot }] }`：
分支按 `default_branch` 在前、其余按名字字母序，标签按名字字母序；`head_commit` 是分支顶端快照的紧凑提交视图
（`CommitView = { snapshot, tree_hash, parents, workspace, author, timestamp, message }`，`snapshot` 即快照 id），
悬空引用（快照记录缺失）保留该行且 `head_commit: null`，不会让整个列表失败；未知仓库 → 404。
`repos.commits { repo, ref?, limit? }` 的 `ref` 缺省为仓库的 `default_branch`，解析时先试分支
`mirror/<repo>/<ref>`，再试标签 `mirror/<repo>/tags/<ref>`，两处都没有 → 点名该 ref 的 404（未知仓库同样 404）。
历史从顶端快照沿 `parents` **广度优先遍历全部父提交**（不是只走第一父），按快照 id 去重，输出按时间戳
**从新到旧**排序（时间戳相同按快照 id 升序），所以合并提交的所有祖先都会出现；快照 id 为 `noa_empty` 的空分支
返回空列表，顶端快照记录缺失（悬空）→ 404，遍历中缺失的父快照视为该支路的根被跳过。`limit` 缺省 30、上限 200，
`0` 或 `>200` → `-32602`；返回前 `limit` 条，`truncated` 表示可达提交多于本次返回。结果形状为
`{ repo, ref, commits: CommitView[], truncated }`，`ref` 回显实际使用的分支 / 标签名。

评审十一个：评论、审批与评审讨论串直接读写评审存储（三张 redb 表：`pr_comments` 键 `(pr, seq)`、`pr_reviews` 键 `(pr, author)`、`pr_threads` 键 `(pr, id)`），合并闸摘要与只读预览读同一套评审存储加 base 策略（均不写）；
未知 PR 一律 404（`-32602` 带 `data.http_status = 404`）：

- `prs.comments.list { number }`：返回 `{ comments: PrComment[] }`，按每 PR 内的 `seq` 升序（最早在前）；
  `PrComment = { seq, author, body, created_us }`，`author` 恒为**连接身份**的名字（`me` 的来源），从不是 token。
- `prs.comments.create { number, body }`（write）：以连接身份追加评论；`body` 去首尾空白后非空、
  ≤ 16 KiB（UTF-8 字节），否则 `-32602`（消息里给出上限）；返回新存的 `PrComment`。
  params 里带的 `author` 一律忽略：作者恒为连接身份。
- `prs.reviews.list { number }`：返回 `{ reviews: PrReview[] }`，每位评审者一行、只含**最新**裁决，
  按 author 排序；`PrReview = { author, verdict, head, created_us }`，`verdict` ∈ `approved|changes_requested`，
  `head` 是**投出时** head 工作区顶端快照的树（tree hash）：`approved` 只在它与合并时的 head 树哈希相等时
  计数，`changes_requested` 则跨 head 始终否决，直到本人重新裁决。
- `prs.review.submit { number, verdict }`（write）：以连接身份记录裁决并**替换**其旧裁决（最新者胜）；
  服务端读取该 PR head 工作区的当前顶端快照，并把其 tree hash 盖进 `head`（head 工作区或快照缺失 → 404）；
  `verdict` 不在两个拼写内 → `-32602`。params 里带的 `author` 同样忽略。
- `prs.comments.create`、`prs.review.submit` 与 `prs.threads.create` / `.reply` / `.resolve` 在 PR 非 open（merged/closed）时一律拒绝：
  `-32602`、消息 `PR is not open (state: …)`，不写入任何东西（只读的六个方法照常应答，`prs.threads.list` / `prs.threads.get` 也在其中）。
- `prs.review.summary { number }`：返回 `{ approvals, changes_requested, stale, required, can_merge, blocking }`——
  三个计数都排除 PR **创建者**（`created_by`，缺失时退回 `author`）自己的裁决；`required` 取自与合并闸
  **同一处**的策略（**base 工作区 head 快照树**的 `.noa/policy.toml`，缺省 0），所以控制台说出的闸就是
  合并真正执行的闸；`stale` 是为**较旧 head** 投出的 `approved` 数量（head 变了就不再计数，控制台用一行
  灰字说明），`changes_requested` 不会因 head 变化被计入 `stale`（它是否决票，仍列在 `blocking` 里）；
  `blocking` 是服务端给出的可读原因（"needs N more approvals"、"X requested changes"、
  "head has moved: N approval(s) are for an older head"，以及 base 策略读不出来时的 "base policy is unreadable: …"），
  空 = 该闸放行。**base 策略读不出来时 `required` 为 `null`、`can_merge` 为 `false`**（与合并的 422
  同源、fail closed）；base 或 head 工作区/快照缺失 → 404（summary 与 submit 都读当前 head）。
- `prs.threads.list { number, limit?, after? }`（read）：返回 `{ head_tree, threads: PrThreadSummary[], next }`——**一页**讨论串，
  `threads` 按每 PR 内的 `id` 升序（创建顺序）且包含 PR 级讨论串（`anchor: null`）；`head_tree` 是当前 diff 对的 head 侧树哈希
  （同 `diff.pr.head_tree`：`merged` 且在库的合并快照 → 合并快照的树，否则 head 工作区顶端快照的树）。
  **是否过时（outdated）由客户端推导、服务端从不存储也不在推送时改写讨论串**：`anchor.head_tree` 与返回的
  `head_tree` 不等即过时（`anchor.head_tree` 为空同样算过时，fail closed）。merged / closed PR 照常可读。
  **分页**（与 `activity.events` 同一套游标形状）：`limit` 缺省 50、上限 200，`0` 或 `>200` → `-32602`（消息 `limit must be 1..=200`）；
  `after` 是讨论串 id，只返回 `id > after` 的讨论串（缺省 = 从第一条起）；`next` 是本页最后一条的 id、表示后面还有，到末尾为 `null`
  （字段始终在线上）。存储每次**最多读 `limit + 1` 行**（多出的一行只为证明还有下一页，不解码），一页答案从不是整个 PR。
  **帖子窗口**：页内每条讨论串是 `PrThreadSummary`——只带**最新 20 条**帖子（按 `seq`，窗口内旧的在前），
  `posts_truncated: true` 表示服务端裁掉了更早的帖子；存储行不变，回复 / 解决与 `prs.threads.get` 仍返回完整的 `PrThread`。
  控制台的 Discussion 与 Changes 两个页签都读此列表，并沿 `next` 翻页取全量。
- `PrThread = { id, anchor: ThreadAnchor | null, posts: PrPost[], resolved_by, resolved_us, created_us }`；
  `PrThreadSummary = PrThread 的全部字段 + posts_truncated: boolean`（只在列表答案里出现）；
  `ThreadAnchor = { path, old_line, new_line, head_tree, line_text }`，行号 1 起且至少一个非空（删除行只有
  `old_line`、新增行只有 `new_line`、上下文行两者都有）；`line_text` 是锚点所指那一行**创建时**的文本，由服务端推导
  （见 `create`）；`PrPost = { seq, author, body, created_us }`，
  `seq` 每讨论串从 1 起、按回复顺序（删帖留下空档、不重编号）；`author` / `resolved_by` 恒为**连接身份**的名字。
- `prs.threads.create { number, body, anchor?: { path, old_line, new_line, head_tree, line_text? } | null }`（write）：
  以连接身份开一条讨论串；PR 非 open → `-32602` "PR is not open"，什么都不写。`body` 与评论同规则
  （去首尾空白后非空、≤ 16 KiB，否则 `-32602`）。`anchor` 缺省或 `null` = PR 级讨论串。给出锚点时**在写入前于线上校验**：
  **head 尚无快照**（head 工作区存在但_tip_ 是 `noa_empty` 哨兵，`diff.pr.head_tree` 为空串）→ 带锚点的创建直接 `-32602`
  （`head has no snapshot yet…`）——空串是存储里「遗留 / 未知」的拼写，拿它铸出的锚点永远不会被判为过期；PR 级讨论串仍可开。
  `head_tree` 必须等于该 PR **当前** head 树哈希（即 `diff.pr.head_tree`）——不等 → `-32602`
  （`head has moved: …`，乐观并发：视图过期就重载，什么都不写）；`path` 必须是 `diff.pr` 文件集合里的一条变更路径
  （含 deleted 路径）——不在 → `-32602`；行号不变量（至少一行、1 起）由存储校验并映射为 `-32602`。
  **`line_text` 由服务端从 diff 对推导、请求里的同名字段被忽略**（老客户端照常可发）：锚点指哪一侧就读哪一侧的 blob——`new_line`
  非空 → head 侧 `path` 的第 `n` 行，否则 `old_line` → base 侧（删除行在 base 里的那一行）；行按与 diff 相同的规则切分（`\r\n`、孤立 `\r` 或 `\n` 都结束一行，终止符去掉——gutter 标的行号就是这里读的行），
  文本去首尾空白并按 1024 字节（字符边界）截断；该侧缺失 / 超过 1 MiB / 是 gitlink、该行不是合法 UTF-8 或 `n` 超过末行 → 存空串，
  **绝不因此拒绝创建**（锚点仍然有效，文本仅供显示）。锚点的 `head_tree` 以校验后的当前值落库；每 PR 至多 500 条讨论串（超了
  `-32602`，不写）。
  返回新存的 `PrThread`；`thread.created` 事件与讨论串行在**同一个写事务**里提交（`subject = merge_request:<repo>:<n>`，
  `actor` = 连接身份，`title` = 请求标题）。
- `prs.threads.reply { number, thread, body }`（write）：以连接身份向已有讨论串追加回复；PR 非 open → `-32602`；
  未知 `thread`（该 PR 上没有此 id）→ 404（`-32602` 带 `data.http_status = 404`），什么都不写；`body` 同评论规则；
  每串至多 200 条帖子（超了 `-32602`，不写）；`seq` 由存储在写事务内分配（最大已存 `seq` + 1，空档不复用）。
  **过时或已解决的讨论串仍可回复**，回复**不会**自动取消解决；`thread.replied` 事件与回复行在同一个写事务里提交。
- `prs.threads.resolve { number, thread, resolved }`（write）：以连接身份解决 / 取消解决讨论串（任何可写身份都可）；
  `resolved: true` 记录 `resolved_by` = 连接身份名与 `resolved_us`，`false` 清空两者；**幂等**：已是目标状态时
  原样返回、保留原 `resolved_by` / `resolved_us`、不追加事件；PR 非 open → `-32602`；未知 `thread` → 404。
- `prs.threads.get { number, thread }`（read）：返回**完整**的 `PrThread`——列表裁掉的全部帖子都在（上限 200 条 × 16 KiB，单条讨论串可接受）；
  merged / closed PR 照常可读；未知 `thread`（该 PR 上没有此 id）→ 404（`-32602` 带 `data.http_status = 404`，消息
  `thread #N of pull request #M not found`，与 reply / resolve 同一形状）。
  `thread.resolved` / `thread.reopened` 事件只在状态真正改变时、与行写入在同一个写事务里提交：`resolved: true` 记「已解决」，`resolved: false` 记「重新打开」——审计流说的是实际发生的事，不是它的反面；幂等的空操作不追加事件。
- `prs.mergeStatus { number }`：**合并闸的只读预览**——与 `prs.merge` 执行**同一套判定**
  （服务端共享同一个求值函数），但不创建合并快照、不推进工作区、不改 PR 记录，也**不写任何对象**——合并树与子树都在内存缓冲里求值，`prs.merge` 在全部门禁通过后才落盘；一个**被挡下的合并也不写对象**。返回
  `{ mergeable, checks, conflicts, blocking }`：`checks` 按求值顺序列出适用的检查，每项
  `MergeCheck = { id, ok, detail }`，稳定 id 为 `state_open`、`workspaces`、`snapshots`、
  `policy_readable`、`verify_claim`、`approvals`、`conflicts`、`policy_preserved`；`mergeable`
  为所有检查均通过。**base 策略读不出来、合并冲突、工作区/快照缺失不是错误**，而是失败的检查项
  （只有未知 PR → 404、意外的存储故障 → 内部错误）。base 策略没有 `[merge]` 表时 `verify_claim`
  与 `approvals` 仍出现且 `ok: true`、`detail: "no gate"`，`policy_preserved` 仅在 base 策略声明了
  `[merge]` 且合并无冲突时出现；策略不可读时止于 `policy_readable`（不列后续闸）。`conflicts`
  是冲突路径列表（`conflicts` 检查的 `detail` 为 `merge conflict in PR #N`）；`blocking` 是合并
  受阻的人类可读原因列表（审批闸失败时与 `prs.review.summary` 的 `blocking` 及 `prs.merge` 422
  的 `blocking` 数组逐项一致，其余失败项各贡献自己的 `detail`）。
标签六个同样只在 RPC 车道，直接读写标签存储（两张 redb 表：`labels` 目录，键为小写名称；
`pr_labels` 归属，键 `(pr, name)`、值为空）。目录是全局的：`LabelRecord = { name, color, description? }`，
名称先 trim 再转小写并校验 `^[a-z0-9][a-z0-9-]{0,31}$`（1–32 字符），所以唯一性**大小写不敏感**
（`Bug` 与 `bug` 是同一个标签）；`color` 必须是 `#rrggbb`（按小写十六进制存储），`description` 可选
（去首尾空白，空串视为缺省；去空白后最多 512 字节，超了 `-32602`）。未知 PR 一律 404（`-32602` 带 `data.http_status = 404`）：

- `labels.list {}`：返回 `{ labels: LabelRecord[] }`，按名称升序（read）。
- `labels.create { name, color, description? }`（write）：新建目录标签并返回 `LabelRecord`；名称/颜色/描述不合法
  或重名（大小写不敏感）→ `-32602`，消息给出原因，不写入任何东西。
- `labels.delete { name }`（write）：删除目录行并**级联**删除每条引用它的 `pr_labels` 与 `issue_labels` 行——与目录删除在
  **同一个写事务**里，所以不会留下穿着目录已不认识的标签的 PR 或 issue；返回 `{ deleted: bool }`
  （目录里没有该名称 → 404；名称按大小写不敏感匹配）。
- `prs.labels.list { number }`：返回 `{ labels: LabelRecord[] }`，按名称升序；目录行已不在的归属行被
  **跳过**，不凭空造记录。
- `prs.labels.bulk { numbers: number[] }`（read）：合并请求列表页用的批量读。原始输入超过 200 个（去重**之前**计数）
  即 `-32602`（消息给出上限）；每个数字在 PR 存储里查一次，**不存在的号码被跳过**而不是整批失败；其余每个
  请求各一条，返回 `{ entries: [{ number, labels: LabelRecord[] }] }`，条目按 `number` 升序（没有标签的请求
  为 `labels: []`），每条 `labels` 按名称升序。
- `prs.labels.set { number, labels: string[] }`（write）：**整体替换**该 PR 的标签集合（一个写事务内先删旧行
  再插新行）；输入去重并按名称排序；每个名称都必须存在于目录，否则 `-32602` 并点名未知名称（一个都不写，
  原集合保持不动）；返回 `{ labels: LabelRecord[] }`（存储后的集合，按名称排序）。
里程碑六个同样只在 RPC 车道，直接读写里程碑存储（一张 redb 表：`milestones` 目录，键为小写名称）。
目录是全局的：`MilestoneRecord = { name, title, description?, due_us?, state }`，名称规则与标签相同（先 trim 再转小写并校验
`^[a-z0-9][a-z0-9-]{0,31}$`，所以唯一性**大小写不敏感**），`title` 去首尾空白后 1–80 字符，`description` 可选
（去空白后最多 512 字节），`due_us` 是可选的截止时间（Unix 微秒；取值范围 0..=253402300799999999，即公元 9999 年末——超范围在 create 与 update 两处都是 `-32602`，不写入），`state` ∈ `open|closed`。
与标签不同，一个 PR 的里程碑**不是**联结表而是 `PrRecord` 自身的一个字段（`milestone: string | null`，至多一个），
所以 `prs.get` / `prs.list` 直接带着它、`prs.list` 按它过滤、列表页用一次 `prs.milestone.bulk` 读整页。
未知 PR / 未知里程碑一律 404（`-32602` 带 `data.http_status = 404`）：

- `milestones.list {}`：返回 `{ milestones: MilestoneRecord[] }`，按名称升序（read）。
- `milestones.create { name, title, description?, due_us? }`（write）：新建目录里程碑（初始 `state = open`）并返回
  `MilestoneRecord`；名称 / 标题 / 描述不合法或重名（大小写不敏感）→ `-32602`，消息给出原因，不写入任何东西。
- `milestones.update { name, title?, description?, due_us?, state? }`（write）：**只改给出的字段**；`description` / `due_us`
  显式给 `null` = 清空，缺省 = 保持原值；`state` 不在两个拼写内 → `-32602`；给出的字段不合法（如空白标题）→ `-32602`
  且**一个字段都不改**；未知里程碑 → 404；返回改后的 `MilestoneRecord`。
- `milestones.delete { name }`（write）：删除目录行并**级联清空**每一条引用它的 PR 的 `milestone` 字段——与目录删除在
  **同一个写事务**里（两张表一起提交），所以不会留下指向目录已不认识的里程碑的 PR；返回
  `{ deleted: true, cleared_requests: <被清空的 PR 数> }`（目录里没有该名称 → 404，名称按大小写不敏感匹配）。
  清空的是字段本身而不是隐藏：同名里程碑重建后，任何 PR 都不会重新指回它。
- `prs.milestone.set { number, milestone? }`（write）：把该 PR 指向一个里程碑（名称按大小写不敏感匹配，按小写存储），
  `milestone` 缺省或 `null` = 清空；目录检查与记录改写在**同一个写事务**里完成，目录里没有该名称 → `-32602` 并点名
  （记录保持原值）；未知 PR → 404；返回存储后的 **`PrRecord`**（不是包装对象）。
- `prs.milestone.bulk { numbers: number[] }`（read）：合并请求列表页用的批量读，规则与 `prs.labels.bulk` **完全相同**——
  原始输入超过 200 个（去重之前计数）即 `-32602`；重复折叠、不存在的号码被跳过；返回
  `{ entries: [{ number, milestone: string | null }] }`，条目按 `number` 升序，没有里程碑的请求为 `milestone: null`
  （始终在线上，不省略）。
- `prs.list` 多一个可选过滤参数 `milestone`（REST 的 `?milestone=` 同形）：按**存储的名称精确匹配**，缺省或空串 = 不过滤；
  过滤发生在存储层、分页之前，所以 `limit` / `offset` 作用于过滤后的集合。
- `prs.create` 多一个可选的 `milestone`：必须是目录里的名称（按大小写不敏感匹配，按小写存储进记录），目录里没有 → 400（RPC 侧
  `-32602` 带 `data.http_status = 400`，消息点名），不创建任何东西。
人员四个同样只在 RPC 车道，是 `PrRecord` 自身的两个字段（`assignee: string | null`，至多一个；`reviewers: string[]`，去重后按名称排序，
始终在线上、没有就是 `[]`），所以 `prs.get` / `prs.list` 直接带着它们。里面的每个名字都是**用户注册表里的身份**（`users` 表的已知用户名，或引导身份
`bootstrap`），从来不是自由文本：注册表里没有 → `-32602` 并点名，什么都不写。PR 的**创建者**（`created_by`，缺失时退回 `author`）**不能**是评审者——
自审不算评审（合并闸本来就不计 TA 的裁决），把自己列进去同样 `-32602` 点名；把创建者设为经办人则没问题。`reviewers` 原始输入最多 10 个
（去重**之前**计数，和本车道的每一个上限一样），超了 `-32602` 给出上限。未知 PR 一律 404（`-32602` 带 `data.http_status = 404`）：

- `prs.assignee.set { number, assignee? }`（write）：把该 PR 指派给一个身份，`assignee` 缺省或 `null` = 取消指派；注册表检查与记录改写在
  **同一个写事务**里完成，注册表里没有该名称 → `-32602` 并点名（记录保持原值）；返回存储后的 **`PrRecord`**（不是包装对象）。
- `prs.reviewers.set { number, reviewers: string[] }`（write）：**整体替换**该 PR 的评审者名单；输入去重并排序后存储；每个名称都必须是已知身份
  且不能是创建者，否则 `-32602` 点名（原名单保持不动）；返回存储后的 `PrRecord`（名单已去重排序）。
- `prs.assignee.bulk { numbers }` / `prs.reviewers.bulk { numbers }`（read）：合并请求列表页用的批量读，规则与 `prs.milestone.bulk` **完全相同**——
  原始输入超过 200 个（去重之前计数）即 `-32602`；重复折叠、不存在的号码被跳过；返回 `{ entries: [{ number, assignee }] }` /
  `{ entries: [{ number, reviewers }] }`，条目按 `number` 升序；没有经办人的请求为 `assignee: null`（始终在线上），没有评审者的请求为 `reviewers: []`。
- `prs.list` 多两个可选过滤参数 `assignee`（按**存储的名称精确匹配**）与 `reviewer`（名单**包含**该身份；REST 的 `?assignee=` / `?reviewer=` 同形）：
  缺省或空串 = 不过滤；过滤发生在存储层、分页之前，所以 `limit` / `offset` 作用于过滤后的集合，并与 `state` / `milestone` 等彼此组合。
- `prs.create` 多两个可选成员 `assignee` 与 `reviewers`，规则与上面完全相同（注册表检查与创建在**同一个写事务**里）：注册表里没有、创建者自列评审者、
  或超过 10 个评审者 → 400（RPC 侧 `-32602` 带 `data.http_status = 400`，消息点名），不创建任何东西。
- `prs.update { number, title?, body? }`（write）：**原地编辑**该合并请求的标题与描述，是 `issues.update` 在合并请求一侧的对应物——**只改给出的字段**
  （缺省或 `null` = 保持原值）；给出的字段先全部规范化（标题去首尾空白后 1–200 字符，正文去首尾空白后 ≤ 64 KiB），不合法 → `-32602` 并点名、一个字段都不改。
  记录改写与 `merge_request.updated` 事件在**同一个写事务**里提交（`actor` 为连接身份，`subject` 为 `merge_request:<repo>:<n>`，`title` 为编辑后的标题）；
  给出的值都与存储值相同、或两个字段都缺省 → 原样返回记录、什么都不写、不追加事件。记录上**没有** `updated_at`：事件就是审计轨迹。
  **已合并（`merged`）的请求是不可变的历史**：→ `-32602`，消息写明 merged history is immutable（状态判定先于字段校验），一个字段都不改；
  **已关闭（`closed`）的请求可以编辑**（在关闭的请求上修正一个错字是正当的；本控制台没有 reopen 方法，关闭即终态——编辑只改标题与描述，不改变状态）。两条写入车道（`prs.create` 与 `prs.update`）共用同一套规范化：标题 trim 后 1..=200 字符、描述 trim 后 ≤ 64 KiB。
  未知 PR → 404（存在性先于字段校验：号码不存在时即使标题也不合法，答案仍是 404）。返回存储后的 **`PrRecord`**（不是包装对象）。
- **删除用户会级联**：`DELETE /api/v1/users/{name}`（admin；RPC 车道为下面的 `users.delete`）在删掉注册表行的**同一个写事务**里，把每一条把 TA 记为 `assignee` 的 PR 清掉该字段、
  每一份 `reviewers` 名单去掉 TA，**删掉 TA 投下的全部评审裁决与评论**（`pr_reviews` / `pr_comments` 行），并把 TA 在评审讨论串里的帖子和解决记录清掉（`pr_threads` 行：根帖是 TA 的讨论串整条删除，其余讨论串去掉 TA 的帖子并把 TA 解决过的重新打开；`seq` 空档保留）——全部与注册表删除在**同一个写事务**里提交（要么都成要么都不成），
  所以已删除评审者的批准不再计数、请求修改不再否决，RPC 这边也不再读到悬空的名字；清掉的是字段本身而不是隐藏——同名用户重建后，任何 PR 都不会重新指回 TA。
  五个计数（作为经办人 / 作为评审者清掉多少条、删掉多少条裁决与评论、改动了多少条讨论串行——删除或改写各计一次）是注册表这次删除的返回值；REST 仍是裸 204（204 不带响应体）。
  同一处 `validate_name` 也让 REST 的 `POST /api/v1/users` 拒绝保留名 `bootstrap`（此前只有 RPC 车道拒绝，现在两条车道一致）。
- `users.create { name, role }`（**admin**）：给**新**账户签发 token，返回 `{ user: UserRecord, token, created: true, note }`——`user` 是公开投影
  `{ name, role, created_us }`（从不带 token 哈希）；`token` 是原始 token，**只在这一个答案里出现一次**：注册表只存它的 sha256，之后任何车道都读不回来
  （`note` 就是 REST 路由那句「现在就存好，之后无法取回」的提醒）。**同一个名字再调一次 = 轮换**：签发新 token 并**重新应用给出的 `role`**（`created_us` 保留，`created: false`），
  旧 token 立即失效——所以轮换也顺带改角色，没有单独的「改角色」方法。正因为注册表每次都会覆盖角色，这里的 `role` 是**必填**成员
  （REST 路由缺省为 reader；在本车道缺省会在轮换时悄悄降权）。名字或角色不合法、以及保留名 `bootstrap`（引导身份从不是注册表行，保留检查在 `validate_name` 里，**两条车道共用**——`POST /api/v1/users` 同样拒绝它）→ `-32602` 点名，什么都不写。**轮换不追加事件**：经由轮换完成角色变更（例如升为 admin）目前在活动日志里不留痕，记为后续（`user.role_changed`）。
- `users.delete { name }`（**admin**）：回放上面那次级联删除，返回 `{ deleted: true, cleared: { assignee, reviewers, verdicts, comments, threads } }`——REST 的裸 204 丢掉的五个计数在这里；
  未知名字（以及 `bootstrap`，它不是行）→ 404（`-32602` 带 `data.http_status = 404`）。
  两个方法都**仅限 admin**：reader 与 operator 一律被守卫以 `-32005` 拒绝，进不到处理器。事件由**注册表**在它自己的写事务里追加、`actor` 为连接身份，本车道从不重复写：
  新行追加一条 `user.created`，轮换不追加，删除追加一条 `user.deleted`。`github.token` 仍**刻意不暴露**（它会签发活的 GitHub 凭据，影响半径留在 HTTP 车道）。
镜像任务管理的三个方法回放 REST 镜像路由背后的同一次实现（`server::mirror`），让控制台 Mirror 页的写操作都走 RPC 车道：
`mirror.jobs.upsert`（write，operator 与 admin）与 `mirror.run`（write，operator 与 admin）对写权限开放，
`mirror.jobs.delete` 是 **admin**（与 REST 的 `DELETE /api/v1/mirror/jobs/{name}` 同为破坏性操作）。

- `mirror.jobs.upsert { job: MirrorJob }`（write）：回放 `POST /api/v1/mirror/jobs`——同一个存储 `upsert`：字段校验
  （`name` 为 `^[a-z0-9][a-z0-9-]{0,63}$`；`remote_url` 只收 `https://` 或 `file://` 且不得内嵌凭据（`@` / `?`）；`github_slug` 为 `owner/name`；
  `branches` 非空、不重复、无冲突，且每个分支衍生的 `mirror.<job>.<sanitized branch>` 工作区名合法）失败 → `-32602` 携带**存储自己的消息**、什么都不写；
  通过则写任务行并让仓库目录跟随（**锁步**：任务名自动登记为 `origin = mirror` 的仓库行，已有行的 `origin` / `created_us` / 描述保留）；
  同名的更新保留请求里未给出的 `last_run_us` / `last_status` / `last_detail` / `last_lane`。返回保存后的 `MirrorJob`（即 REST 的 201 响应体）。
- `mirror.jobs.delete { name }`（**admin**）：回放 `DELETE /api/v1/mirror/jobs/{name}` 的同一删除（`mirror::delete_job_guarded`，两条车道共用）：
  删任务行、清理 `<scratch>/<name>.git` 暂存克隆，并让仓库目录行跟随——但仍有 **open** PR 引用该任务名时（或 open PR 列表读不出来，fail-closed）
  **仓库目录行保留**（REST 只写警告日志，裸 204 丢掉这个事实）。返回 `{ deleted: true, repo_kept }`：`repo_kept` 恰在为该原因保留目录行时为 `true`；
  仓库目录行删除失败本身只记日志，不改变该标志。未知任务名 → 404（`-32602` 带 `data.http_status = 404`）。
- `mirror.run { job? }`（write）：回放 `POST /api/v1/mirror/run` 的同一后台启动（`mirror::spawn_run`，在引擎的 `RUN_LOCK` 下与调度器串行）：
  给出 `job` 只运行该任务，缺省或 `null` 运行全部 `enabled` 任务；立即返回 `{ started: true }`（REST 的 202 响应体）。**不存在的 `job` 名不会被拒绝**：
  任务照样启动并立即应答 `started: true`，随后引擎只记日志 `unknown job` 并返回——**不记录任何东西**（没有这一行可轮询）——与 REST 车道完全一致。

仓库目录的删除在两条车道都提供：RPC 侧的 `repos.delete { name }`（**admin**，与 REST 的 `DELETE /api/v1/repos/{name}` 共用同一份守卫删除
`repo_registry::delete_repo_guarded`，两条车道共用）。按 REST 的同一顺序守卫：目录里没有该名称（幽灵名，即使有同名镜像任务或 open PR）
→ 404（`-32602` 带 `data.http_status = 404`，消息 `repo '<name>' not found`）；仍有存活的镜像任务
→ 409（`-32602` 带 `data.http_status = 409`，消息 `repo '<name>' still has a mirror job; delete the job first`）；
仍有 **open** 的合并请求 → 409（`-32602` 带 `data.http_status = 409`，消息 `repo '<name>' has N open PR(s); close or merge them first`）；
三种拒绝都不改任何数据。通过后在一个写事务里删掉目录行，并删掉该仓库名下的引用（`<name>/` 前缀；唯一的例外是保留的旧 `mirror` 行：目录行照删，但它的 `mirror/` 引用是副本命名空间，不随删除清掉）并返回 `{ deleted: true }`——
REST 的裸 204 丢掉的字段在这里。与 `mirror.jobs.delete` 不同，没有 `repo_kept`：存在 open PR 时本方法直接拒绝而不是保留目录行。
删除不追加活动事件（`repos.delete` 与 `repos.register` 同在尚未挂钩的残余清单里）。

issue 八个同样只在 RPC 车道，直接读写 issue 存储（三张 redb 表：`issues` 以自增的 `number` 为键；
`issue_comments` 键 `(issue, seq)`；`issue_labels` 键 `(issue, name)`、值为空）。`IssueRecord = { number, project, title, body, author, state, created_us, updated_us }`，
`state` ∈ `open|closed`；`author` 恒为**连接身份**的名字（`me` 的来源），从不是 token。
`IssueComment = { seq, author, body, created_us }`，`seq` 是**每 issue 独立**的自增序号（从 1 起）。
未知 issue 一律 404（`-32602` 带 `data.http_status = 404`；存在性先于字段校验：号码不存在时，即使字段也不合法，答案仍是 404；JSON 类型/结构错误在进处理器前就已被拒）：

- `issues.list { project?, state? }`（read）：返回 `{ issues: IssueRecord[], truncated: bool }`，按 `number` 升序；
  `project` 按存储值**精确匹配**、缺省或空串 = 不过滤；`state` ∈ `open|closed`（去空白、**大小写不敏感**）、缺省或空串 = 全部，其他拼写 → `-32602`。
  没有分页：最多返回 500 条，更多匹配时 `truncated: true`。
- `issues.get { number }`（read）：返回 `{ issue: IssueRecord, labels: LabelRecord[], comments: IssueComment[] }`——
  label 按名称升序（目录行已不在的归属行被跳过），comment 按 `seq` 升序（最早在前）。
- `issues.create { project, title, body }`（write）：新建 issue 并返回 `IssueRecord`；`author` 恒为连接身份（params 里带的 `author` 一律忽略）；
  `project` 去首尾空白后 1–64 字符，`title` 去首尾空白后 1–200 字符，`body` 去首尾空白后最多 64 KiB——不合法 → `-32602` 消息给出原因，什么都不写。
  新 issue 的 `state = open`，`created_us = updated_us` 为服务端当前微秒。
- `issues.update { number, title?, body? }`（write）：**只改给出的字段**（缺省或 `null` = 保持原值）；给出的字段先全部校验（标题 1–200 字符、正文 ≤ 64 KiB），
  不合法 → `-32602` 且一个字段都不改；真正改写时 `updated_us` 置为当前微秒；两个字段都缺省、或给出的值都与存储值相同，则原样返回记录且不动 `updated_us`。返回存储后的 `IssueRecord`。
- `issues.close { number }` / `issues.reopen { number }`（write）：把状态改为 `closed` / `open`；**幂等**——对已经处于目标状态的 issue
  原样返回同一记录且不动 `updated_us`，真正的状态转换才更新 `updated_us`；返回存储后的 `IssueRecord`。
- `issues.comments.create { number, body }`（write）：以连接身份追加评论（params 里的 `author` 忽略）；`body` 去首尾空白后非空且 ≤ 16 KiB，
  否则 `-32602`（消息给出上限）；`seq` 由存储按每 issue 自增分配；返回新存的 `IssueComment`。评论不受 issue 状态限制（关闭后仍可评论）。
- `issues.labels.set { number, labels: string[] }`（write）：**整体替换**该 issue 的标签集合（一个写事务内先删旧行再插新行，规则与 `prs.labels.set` 相同：
  输入去重、转小写并按名称排序；每个名称都必须存在于标签目录，否则 `-32602` 点名未知名称且一个都不写，原集合保持不动）；
  返回 `{ labels: LabelRecord[] }`（存储后的集合，按名称排序）。
`search.query { q, kinds? }`（read）是控制台搜索页的**一次调用**：不再在浏览器里对 `repos.list` / `prs.list` / 逐仓库 `runs.list` / `users.list`
扇出再过滤，而是服务端一次读遍全部可读语料。`q` 去首尾空白后 1–200 字符（空白 / 超长 / 缺省 → `-32602`），
按**大小写不敏感的子串**匹配各语料里人会输入的字段：项目的 `name` + `description`；合并请求的 `title` + `repo` + `author` + `#number`；
issue 的 `title` + `body` + `project` + `author` + `#number`；标签的 `name` + `description`；里程碑的 `title` + `name` + `description`；
运行的 `repo` + `kind` + `actor` + `#number`，以及 `head_sha` 的**前缀**（粘贴开头的几位十六进制即可，中段不算）；用户的 `name`。
每个语料在**一个读事务**里读完、七个语料并行、各封顶 **50 条**——上限约束的是**答案**而不是扫描，所以较旧的运行仍能被更窄的查询命中。
运行没有全服务端列表，这里直接扫 `runs` 表，取**所有仓库合计最新启动（`started_us`）的 50 条**、按新到旧返回（同一微秒内按仓库名、号码降序）。`kinds` 可选地收窄语料
（`projects` | `merge_requests` | `issues` | `labels` | `milestones` | `runs` | `users`；缺省或空数组 = 全部；未知拼写 → `-32602` 并点名）。
**用户语料跟随 `users.list` 自己的能力**：方法本身是 read，但只有能调 `users.list` 的身份（admin）会搜账号表；其他身份得到空的 `users` 数组
且 `users_searchable: false`——不是拒绝，其余六个语料照常应答。用户命中是存储行的公开投影 `{ name, role }`，token 哈希从不离开注册表。
返回 `{ query, projects: RepoEntry[], merge_requests: PrRecord[], issues: IssueRecord[], labels: LabelRecord[], milestones: MilestoneRecord[], runs: RunRecord[], users: UserHit[], users_searchable: bool }`。
`activity.events { limit?, before?, kinds?, actor? }`（read）是控制台活动页的**一次调用**：读服务端的活动日志——一张只追加的 `events` 表
（键 `(day, seq)`：`day` 为 Unix 天、`seq` 为当天单调递增的序号，所以键按时间排序，保留策略可整天删除）。
控制台不再在浏览器里对 `repos.list` + `prs.list` + `snapshots.list` + 十个 `runs.list` 扇出再合并。
每个**被挂钩的**写方法都恰好追加一条事件，`actor` 是处理程序已握有的身份名（RPC 车道为连接身份，REST 车道为中间件解析的身份；没有身份时记 `system`）。**尚未挂钩**（记作残余）：`prs.labels.set`、`issues.labels.set`、`prs.milestone.set`、`repos.register`、`repos.delete`、`mirror.jobs.upsert`、`mirror.jobs.delete`、`mirror.run`、`snapshots.export`（只写用户的镜像暂存克隆，不改任何存储表）。**账号事件**（`user.created` / `user.deleted`）只对能读 `users.list` 的角色（admin）可见：对其他人，存储扫描**在计数分页与探针之前**就跳过这些行——它们不占页位、不参与 `next` 的计算，指针指向被隐藏行时按**未知游标**拒绝（`-32602`），所以非 admin 请求 `kinds: ["user.created"]` 得到空页且 `next: null`，也无法借此推断隐藏行的存在或数量。（仍在文档内的残余：可见的 id 形如 `<day>:<seq>`，号码的空档本身能说明某天有事件被隐去。）
事件的 `kind` 是稳定字符串：`merge_request.created` / `.updated` / `.closed` / `.merged`、`review.submitted`、`comment.created`
（**只有一种**，由 `subject` 区分是合并请求的评论还是 issue 的评论）、`thread.created` / `.replied` / `.resolved` / `.reopened`、`issue.created` / `.updated` / `.closed` / `.reopened`、
`label.created` / `.deleted`、`milestone.created` / `.updated` / `.deleted`、`assignee.set`、`reviewers.set`、`user.created` / `.deleted`。
每条记录为 `{ id, kind, actor, subject, title, created_us }`：`id` 为 `<day>:<seq>`（翻页游标）；`subject` 是事件发生在什么上
（`merge_request:<repo>:<n>`、`issue:<n>`、`label:<name>`、`milestone:<name>`、`user:<name>`，页面据此深链）；`title` 是当时的记录标题（名称），最多 200 字符。
**原子性**：在存储写法自然的地方，事件与变更写入**同一个写事务**（记录插入 / 请求编辑 / 评审 / 评论 / 讨论串 / 状态变更 / 标签 / 里程碑 / 人员 / 用户——事件写失败则一起回滚）；
`prs.merge` 与 `prs.close` 不是单事务（合并落三个存储，关闭走通用 `put`），它们在最后一次写成功**之后**记录，记录失败只写日志、绝不让用户的动作失败。
没有改变任何东西的写（重复关闭、同值更新、同一位经办人、已有用户的 token 轮换、幂等的讨论串解决）不追加事件。
`limit` 缺省 60、上限 200（0 或超过 200 → `-32602`）；`before` 是上一页 `next` 给出的游标 id，只返回**严格更早**的事件；
格式不对或指向不存在的行（例如已被保留清理删掉）→ `-32602`。
`kinds` 可选地按**精确 kind 拼写**过滤（去重；缺省或空数组 = 全部；未知拼写 → `-32602` 点名该拼写并列出全部已知 kind），`actor` 可选地按**精确身份名**过滤（去首尾空白；空串 = 全部；上限 64 字符，超长 → `-32602`）。
两个成员彼此之间、以及与 `before` / `limit` 之间都是 **AND** 组合，且**过滤发生在分页之前**：由匹配的行填满一页，扫描会读并解码被跳过的行。
返回 `{ events: EventRecord[], next: string | null }`：`next` 是**本次返回的最后一行**的 id，只有扫描到表头都没有更早的匹配行时才为 `null`（多读一条匹配行来判断）——不会出现空的尾页。
**保留策略目前是手动的**：`EventStore::prune_before(day)` 暴露在存储上并有测试，但没有定时器调用它。
备份导出在两条车道都提供：RPC 侧的 `admin.export { out? }`（**admin**，与 REST 的 `POST /api/v1/admin/export` 是同一次实时导出 `backup::export_state`，让 Settings 页不必走 REST 车道）。
`out` 去首尾空白（**仅 RPC 侧**；REST 原样使用请求体里的 `out`）；缺省、`null` 或空白 → `noa-backup`（相对路径按**服务器进程**的工作目录解析）。⚠️ `out` 是**服务器上**的目录路径（不是浏览器机器）：
服务端会在那里创建目录、写入数据库文件副本、对每个镜像暂存克隆做 `git bundle` 并写 `manifest.json`，与 REST 路由完全相同的影响半径——所以本方法仅限 admin。
导出期间短暂持有数据库写事务（读者照常可用，MVCC），产物逐个计算 sha256；同一目录可重复导出（覆盖同名产物与 `manifest.json`）。
返回 `{ schema, version, out, files: [{ name, sha256, bytes }] }`：`schema` 恒为 `noa.backup/1`，`version` 是服务端版本，`out` 回显实际写入的目录（去首尾空白后的解析结果），`files` 至少含 `noa.redb`（其后每个镜像暂存克隆一个 `<job>.bundle`），`sha256` 为 64 位小写十六进制、`bytes` 为字节数。
**本方法是延迟操作（deferred）**：dispatch 立即返回操作句柄 `{ op_id, expires_in }`，导出（数据库拷贝 + 每个暂存克隆一个 `git bundle` + 写 manifest）在 dispatch 路径之外运行，结果通过内建的 `op.status` 收集。
为什么不能同步：RPC 车道的 dispatch 在数秒处就会被**活性守卫**取消（它是活性守卫，从来不是上游预算）——同步导出会在数据库拷完后被掐断、bundle 还在跑、`manifest.json` 不会被重写，再次导出就会在新的 `noa.redb` 旁留下**过期的 manifest**，恢复演练的校验和会失败。
成功结算为 `completed`，`result` 即上面的 manifest；失败结算为 `failed`，`error` 带 `INTERNAL_ERROR`（`-32603`，`data.http_status = 500`）与导出自己的消息（管理员修备份要看的就是这条）。
REST 路由的响应体就是这份 manifest 本身（`{ schema, version, files }`，没有 `out`），它是普通 axum 处理器、不受 dispatch 窗口约束；两条车道共用同一次导出实现。
失败（例如 `out` 不可写、某个 bundle 失败）→ `-32603`，消息是**服务端导出的原始失败原因**（如 `create out dir: ...` / `write manifest: ...`）——admin 排障要的就是这条细节，不是笼统的 `internal server error`；失败的导出可能已在目录里留下部分文件。
导出不改任何存储表，因此不追加活动事件。
`snapshots.export { repo, id }`（write；operator 与 admin）是快照详情页的导出动作（切片 7j）：回放 `POST /api/v1/repos/{name}/snapshots/{id}/export` 的同一次导出（两车道共用同一个守卫 `snapshot_export::export_snapshot_guarded`），把 noa 原生快照序列化进镜像暂存克隆 `<repo>.git` 的 `refs/heads/noa/<workspace>`——下一轮回灌据此把提交带回 origin。`repo` 是镜像任务名，**不查仓库目录**：与 REST 路由一致，只检查 `<scratch_dir>/<repo>.git` 是否存在（有暂存目录但没有仓库目录行的名字照样导出）；**两条车道共用同一条名字规则**（`validate_export_repo`）：去首尾空白后必须是一个路径段——空串、含 `/` 或 `\` 或 NUL、含 `:`（Windows 盘符）、以及 `.` / `..` 全部拒绝，且在**任何文件系统查找之前**拒绝（REST 的 `{name}` 是百分号解码后的捕获：`..%2Fpilot`、`%2Ftmp%2Fx` 都会解出分隔符，不拒绝就会逃出暂存目录甚至替换 join 的基路径）→ RPC `-32602`、REST 400（`{ error }`）。`id` 是快照 id。返回 `{ commit, ref }`：`commit` 是新建 git 提交的 SHA-1（40 位十六进制），`ref` 恒为 `refs/heads/noa/<workspace>`（工作区名取自快照记录本身）。暂存目录不存在 → 404 `no mirrored repo '<repo>'`；快照不存在 → 404 `snapshot <id> not found`（两车道消息一致；RPC 侧映射为 `-32602` 并带 `data.http_status = 404`）；**快照存储读故障**（不是「不存在」的那种故障，例如存储损坏）现在两车道都答 500 `snapshot store: …`（此前 REST 把这类故障一并折叠成 404）；序列化或 git 失败 → `-32603`、`data.http_status = 500`，消息就是 REST 500 体里的那条 `{ error }`（保持 REST 的信息量，不是笼统的 `internal server error`）。导出只写暂存克隆的 git 对象与引用，不改任何存储表，因此不追加活动事件。
`refs.resolve { refs: [{ kind, value }] }`（read）是把正文里的交叉引用变成链接的**服务端一半**（切片 7i）：合并请求与 issue 存在**两个独立的存储、各自自增的编号空间**里，所以裸写的 `#7` 天生有歧义——可能是 issue、合并请求、两者都是或都不存在——控制台**从不猜**：只问服务端，只链接解析得出的结果，解析为空的保持作者写的原文。`refs` 每项为 `{ kind: "number" | "user", value }`：`#N` 与 `!N` 都是 `kind: "number"`（客户端决定问哪种拼写），服务端**同时**查两个存储，答案里 `issue` 与 `merge_request` 各为 `{ number, title }` 或 `null`——所以 `#7` 可能同时解析出两个目标（控制台渲染两个锚点：`#7` 指 issue、紧随的 `!7` 指合并请求，各带自己的标题），`!7` 只认合并请求；`kind: "user"` 是 `@name`，按注册表自己的名称规则**精确、大小写敏感**地匹配（`user_registry::validate_name`，外加引导身份 `bootstrap`——它不是注册表行，却是正文可以提到的身份），拼写不合规则的回答 `user: null` 而不是报错。
**不泄漏裁决**：用户解析只答 `{ name }`——不带角色、不带 `created_us`、不带任何 token 材料——且本方法是 read，与它装饰的正文同级（`users.list` 仍是 admin）：正文里写了 `@ada`，名字本来就对所有能读该正文的人可见，把它解析成已知身份并不透露新东西。读者能多得到的只是一个精确匹配的存在性探测（某个正文没写过的名字是否存在），每次调用至多 100 个名字、无前缀匹配、无枚举——而这个事实在该账号写过的任何工件上本来就看得见，仅此而已。
上限与校验：每次调用至多 100 个引用（按**原始输入**计数、去重之前；超了 `-32602` 并给出上限）；`number` 的 `value` 必须是正整数的规范十进制拼写（纯 ASCII 数字、无符号、无前导零；其他形状 `-32602` 并点名该值）；整批先校验再读存储，被拒的调用什么都不读。答案为 `{ refs: [{ kind, value, issue, merge_request, user }] }`——每个输入一条、顺序与输入一致（重复保留），不适用的成员一律为 `null`；空数组答空数组。存储故障是常量内部错误。不写任何东西，因此不追加活动事件。
`#[derive(TS)]` 在 `cargo test` 时导出到 `packages/webui/src/bindings/`（每类型一个文件），
测试还会核对 bindings 目录里的文件与 `#[ts(export_to)]` 声明**完全一致**（无缺、无孤儿）。
改了 Rust 结构而不提交生成的 TS，CI 会红。

**探针**：`GET /api/health` 不需鉴权（服务面把探针豁免于 RPC/鉴权之外），返回
`{"status":"ok","service":"noa-server","version":"…","auth":"token|unconfigured"}`，
供负载均衡与客户端轮询层使用。

## 通用约定

- 所有列表端点的 `limit` 缺省 50、上限 1000（`limit=0` → 400）；
- 分页参数**内联**在查询字符串（无嵌套包裹对象）；
- 服务端自定义字段（如 `number`、`started_us`）由服务端赋值，客户端提供值被覆写；
- 错误不泄露内部细节（`internal server error` 常量形状），细节进服务端日志。
