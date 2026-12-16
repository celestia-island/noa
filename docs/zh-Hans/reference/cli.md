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

## 从 noa-server 原生拉取

在 noa-server 上以 `origin = manual` 注册的仓库没有 git 镜像，因此 `clone` / `pull` / `push`
（全都走 git 子进程）无法访问它们。用 `--noa` 添加的远端改为访问服务端自己的读 API
（`/api/v1/refs`、`/snapshots`、`/tree/{hash}`、`/blob/{hash}`）：

```bash
noa remote add rsoc http://noa.example.com:3016/hed-rsoc-platform/master --noa
NOA_SERVER_TOKEN=<bearer> noa pull -r rsoc
NOA_SERVER_TOKEN=<bearer> noa fetch -r rsoc   # 列出服务端知道的全部 ref
```

- URL 形式为 `<server base>/<repo>/<branch>`：第一段路径是仓库，其后是分支（分支可含 `/`）。
- `pull` 选择 ref `<repo>/<branch>`，不存在时回退到 `mirror/<repo>/<branch>`；它分页扫描全局
  快照列表直到找到该快照，把所有 tree 与 blob 拉进本地对象库（逐一校验哈希），把文件写到工作区，
  并把 `HEAD` ref 与 `default` 工作区头推进到该快照。
- bearer token 从 `NOA_SERVER_TOKEN`（回退 `NOA_API_TOKEN`）读取，绝不写入 `.noa/config`。
- 只写快照里存在的文件；磁盘上已有而快照未提及的文件保持不变（这是物化，不是干净的 checkout）；
  路径上已有的符号链接既不会被跟随也不会被删除——冲突条目会被拒绝。
- 被拒绝的拉取**不写入任何工作区文件**：所有路径都会在首次写入前校验（落到工作区之外、
  任何深度的 `.noa/` 或 `.git/` 之内、或包含 `.`/`..` 分量的树条目都会被拒绝），中途失败会
  还原本次拉取改动过的一切。它可能已经初始化 `.noa/` 并存储了已获取的对象。
- 指向 `noa_empty` 哨兵的 ref 会跳过快照扫描且不物化任何文件；两个头都设为该哨兵。
- 这一通道不支持 `push`；镜像仓库继续通过其 git 远端工作。

- 引用名整名匹配；含控制字符、空/`.`/`..` 分量的异常 ref 会被跳过并告警，不影响整份列表；
  实际被选中的 ref 仍严格校验。
- 工作量有界：树嵌套 ≤256 层、活跃条目 ≤2^20、计入扩展量 ≤256 MiB（条目字节 + 待处理节点携带的祖先链）、
  单次拉取 ≤2^18 个 blob 与 8 GiB blob 字节；超限快速失败，不会耗尽内存。
- 被覆盖的文件在拉取期间被**移到** `.noa/pull-tmp/`，成功后删除；失败则改名还原。中断残留会在下次
  拉取开始时清扫，因此该目录通常是空的。
- 若快照记录的 author / message / workspace / parents 含 bearer，则拒绝该记录（否则会被本地存储并由
  `noa log` 打印）。

## verify 与账本

`noa verify` 是验证账本的 CLI 写者：记录以 `verify.run/1` schema 追加到当前工作区的
智能体日志（JSONL，仅追加）。记录可携带 `hardware=<hw-id>` 绑定（配合工作区侧的
硬件注册表审计）。

> 权威账本在文件侧（`/mnt/work/verify-ledger/`）；CLI 写入是 fail-open 双写——开放
> 写者不验链是设计裁决，链校验由读取器完成。
