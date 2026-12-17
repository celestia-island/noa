# CLI 参考

`noa` 是工作区侧的命令行入口（clap 派生；`noa --help` 查看实时签名）。所有命令都在
一个已 `noa init` 的仓内运行。

## 命令一览

| 命令 | 用途 |
|---|---|
| `noa init` | 把当前目录初始化为 noa 仓（创建 `.noa` 元数据目录） |
| `noa status` | 当前工作区状态：head、未提交变更、工作区列表 |
| `noa log` | 当前工作区的快照历史（截断渲染 + 父链遍历） |
| `noa snapshot` | 快照操作（创建 / 查看） |
| `noa workspace` | 工作区管理：`workspace create <name>`（按智能体隔离）、切换、列表 |
| `noa remote` | 远端管理（add / set-url / list） |
| `noa push` / `noa pull` / `noa fetch` / `noa clone` | 与远端同步（git 兼容语义） |
| `noa resolve <path>` | 解析嵌套路径到树条目 |
| `noa coauthor` | 为提交附加合作者（智能体协作署名） |
| `noa hook` | 管理仓钩子（带哨兵标记，安全覆盖既有钩子） |
| `noa verify` | 向当前工作区的智能体日志追加 `verify.run/1` 记录（JSON 走 stdin 或 `--file`）——验证账本 CLI 写者 |
| `noa sync` | 同步操作 |
| `noa storage` | 存储后端操作 |
| `noa pr` | PR 生命周期（forge 无关）：`pr create` / `pr list` / `pr diff` 等 |

## 工作区隔离的工作流

```bash
noa init
noa workspace create agent-a      # 智能体 A 的隔离工作区
# … 在工作区内编辑 …
noa snapshot -m "agent-a 的变更"
noa log                           # 只看到本工作区的父链
```

多个智能体各自 `workspace create`，互不可见对方的 head 与内容——这是 noa 与传统
分支工作流的根本差异：隔离单位是工作区，不是引用。

## 服务端协同

CLI 的 push/pull/fetch/clone 与服务端 `/git/*` 智能协议互通（同 git 兼容语义）；对认证远端，
`NOA_GIT_USER` + `NOA_GIT_PASS` 环境变量注入凭据（clone/push/pull 都注入；token 只用于传输、
**永不落盘** `.git/noa/config`）。远端指向 noa-server 时：

```bash
noa remote add origin http://noa.example.com:3016/git/noa
noa push origin master
```

推送走 receive-pack，需要已认证身份（token 即密码；角色需可写）。注意 `noa push` 发布的是
**当前工作区快照**（客户端侧序列化为 `[noa export]` git 提交）——编辑后先 `noa snapshot create`
再 push；直接 push 未快照的改动会发布旧快照。

## noa-server 上的原生远端

在 noa-server 上以 `origin = manual` 注册的仓库没有 git 镜像，因此基于 git 的 `clone` / `pull` /
`push` 通道无法访问它们。用 `--noa` 添加的远端改为访问服务端自己的读 API
（`/api/v1/refs`、`/snapshots`、`/tree/{hash}`、`/blob/{hash}`）：

`libnoa::remote::pull_plan_from_server(root, server_base, token, repo, branch)` 把整个快照的 tree 与
blob 拉进本地对象库，返回内存中的 `PullPlan`，**不写任何快照内容文件**（会初始化 `.noa/`，并可能创建/更新 `.gitignore`）；由物化器消费该计划。bearer 由
调用方显式传入（此处不从环境读取，也绝不持久化）。

- `(repo, branch)` 选择 ref `<repo>/<branch>`，不存在时回退 `mirror/<repo>/<branch>`；分支可含 `/`。
- 引用名整名匹配；含控制字符、空/`.`/`..` 分量或超过 128 字节的 ref 会被**跳过并告警**。
- 工作量有界：树嵌套 ≤256 层（`tree nesting reaches the 256-level cap below …`）、活跃条目 ≤2^20（`live entries exceed …`）、
  计入扩展量 ≤256 MiB（含祖先链与被持有两次的叶子路径，`accounted bytes exceed …`）、单次计划
  ≤2^18 个 blob 与 8 GiB blob 字节。
- 若快照记录的 `author` / `message` / `workspace` / `parents` 含 bearer，则**拒绝**并指出字段（fail-closed）。
- 所有返回值都在模块边界被脱敏：快照自由文本、ref 名与 ref id。若计划的叶子路径含 bearer 则**拒绝**
  该计划（路径会被回显进文件系统错误，故不脱敏）。
```bash
noa remote add rsoc http://noa.example.com:3016/hed-rsoc-platform/master --noa
NOA_SERVER_TOKEN=<bearer> noa fetch -r rsoc   # 列出服务端知道的全部 ref
```

`fetch` 与 `pull` 需要 bearer，从 `NOA_SERVER_TOKEN`（回退 `NOA_API_TOKEN`）读取；它绝不写入 `.noa/config`。

- URL 形式为 `<server base>/<repo>/<branch>`：第一段路径是仓库，其后是分支（分支可含 `/`）。
- `fetch` 列出服务端的 ref 并缩写其 id。引用名整名匹配；含控制字符、空/`.`/`..` 分量或超过
  128 字节的 ref 会被**跳过并告警**，因此单个异常 ref 不会破坏整份列表。
- 数据层还提供 `libnoa::remote::pull_plan_from_server`：把整个快照的 tree 与 blob 拉进本地对象库，
  返回内存中的 `PullPlan`，**不写任何快照内容文件**（会初始化 `.noa/`，并可能创建/更新 `.gitignore`）。
- 工作量有界：树嵌套 ≤256 层、活跃条目 ≤2^20、计入扩展量 ≤256 MiB（条目字节 + 待处理节点携带的
  祖先链）、单次计划 ≤2^18 个 blob 与 8 GiB blob 字节；超限快速失败。
- 若快照记录的 `author` / `message` / `workspace` / `parents` 含 bearer，则**拒绝**该记录（fail-closed）。
- `noa fetch -r <remote>` 列出服务端 ref；`noa pull -r <remote>` 把快照物化进工作区（journal、路径安全、推进 head）。

## verify 与账本

`noa verify` 是验证账本的 CLI 写者：记录以 `verify.run/1` schema 追加到当前工作区的
智能体日志（JSONL，仅追加）。记录可携带 `hardware=<hw-id>` 绑定（配合工作区侧的
硬件注册表审计）。

> 权威账本在文件侧（`/mnt/work/verify-ledger/`）；CLI 写入是 fail-open 双写——开放
> 写者不验链是设计裁决，链校验由读取器完成。
