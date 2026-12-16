# CLI 參考

`noa` 是工作區側的命令列入口（clap 派生；`noa --help` 查看即時簽名）。所有命令都在
一個已 `noa init` 的儲存庫內執行。

## 命令一覽

| 命令 | 用途 |
|---|---|
| `noa init` | 把目前目錄初始化為 noa 儲存庫（建立 `.noa` 中繼資料目錄） |
| `noa status` | 目前工作區狀態：head、未提交的變更、工作區列表 |
| `noa log` | 目前工作區的快照歷史（截斷渲染 + 父鏈走訪） |
| `noa snapshot` | 快照操作（建立 / 查看） |
| `noa workspace` | 工作區管理：`workspace create <name>`（按智慧型代理隔離）、切換、列表 |
| `noa remote` | 遠端管理（add / set-url / list） |
| `noa push` / `noa pull` / `noa fetch` / `noa clone` | 與遠端同步（git 相容語意） |
| `noa resolve <path>` | 解析巢狀路徑到樹條目 |
| `noa coauthor` | 為提交附加合作者（智慧型代理協作署名） |
| `noa hook` | 管理儲存庫鉤子（帶哨兵標記，可安全覆蓋既有鉤子） |
| `noa verify` | 向目前工作區的智慧型代理日誌追加 `verify.run/1` 紀錄（JSON 走 stdin 或 `--file`）——驗證帳本的 CLI 寫入者 |
| `noa sync` | 同步操作 |
| `noa storage` | 儲存後端操作 |
| `noa pr` | PR 生命週期（forge 無關）：`pr create` / `pr list` / `pr diff` 等 |

## 工作區隔離的工作流程

```bash
noa init
noa workspace create agent-a      # agent A's isolated workspace
# … edit inside the workspace …
noa snapshot -m "agent-a's changes"
noa log                           # sees only this workspace's parent chain
```

多個智慧型代理各自 `workspace create`，互不可見對方的 head 與內容——這是 noa 與傳統
分支工作流程的根本差異：隔離單位是工作區，不是引用。

## 伺服器端協同

CLI 的 push/pull/fetch/clone 與伺服器端 `/git/*` 智慧協定互通（同 git 相容語意）；對需要驗證的
遠端，以 `NOA_GIT_USER` + `NOA_GIT_PASS` 環境變數注入憑證（clone/push/pull 皆注入；token 僅用於
傳輸、**永不落盤** `.git/noa/config`）。遠端指向 noa-server 時：

```bash
noa remote add origin http://noa.example.com:3016/git/noa
noa push origin master
```

推送走 receive-pack，需要已驗證身分（token 即密碼；角色需可寫）。注意 `noa push` 發布的是
**目前工作區快照**（用戶端側序列化為 `[noa export]` git 提交）——編輯後先 `noa snapshot create`
再 push；直接 push 未快照的改動會發布舊快照。

## 從 noa-server 原生拉取

在 noa-server 上以 `origin = manual` 註冊的倉庫沒有 git 鏡像，因此 `clone` / `pull` / `push`
（全都走 git 子行程）無法存取它們。以 `--noa` 加入的遠端改為存取伺服器自己的讀取 API
（`/api/v1/refs`、`/snapshots`、`/tree/{hash}`、`/blob/{hash}`）：

```bash
noa remote add rsoc http://noa.example.com:3016/hed-rsoc-platform/master --noa
NOA_SERVER_TOKEN=<bearer> noa pull -r rsoc
NOA_SERVER_TOKEN=<bearer> noa fetch -r rsoc   # 列出伺服器知道的所有 ref
```

- URL 形式為 `<server base>/<repo>/<branch>`：第一段路徑是倉庫，其後是分支（分支可含 `/`）。
- `pull` 選擇 ref `<repo>/<branch>`，不存在時回退到 `mirror/<repo>/<branch>`；它分頁掃描全域
  快照列表直到找到該快照，把所有 tree 與 blob 拉進本機物件庫（逐一校驗雜湊），把檔案寫到工作區，
  並把 `HEAD` ref 與 `default` 工作區頭推進到該快照。
- bearer token 從 `NOA_SERVER_TOKEN`（回退 `NOA_API_TOKEN`）讀取，絕不寫入 `.noa/config`。
- 只寫快照裡存在的檔案；磁碟上已有而快照未提及的檔案保持不變（這是物化，不是乾淨的 checkout）；
  路徑上已有的符號連結既不會被跟隨也不會被刪除——衝突條目會被拒絕。
- 被拒絕的拉取**不寫入任何工作區檔案**：所有路徑都會在首次寫入前校驗（落到工作區之外、
  任何深度的 `.noa/` 或 `.git/` 之內、或包含 `.`/`..` 分量的樹條目都會被拒絕），中途失敗會
  還原本順拉取改動過的一切。它可能已經初始化 `.noa/` 並儲存了已取得的物件。
- 指向 `noa_empty` 哨兵的 ref 會跳過快照掃描且不物化任何檔案；兩個頭都設為該哨兵。
- 這一通道不支援 `push`；鏡像倉庫繼續透過其 git 遠端工作。

- 引用名整名匹配；含控制字元、空/`.`/`..` 分量的異常 ref 會被跳過並告警，不影響整份清單；
  實際被選中的 ref 仍嚴格校驗。
- 工作量有界：樹嵌套 ≤256 層、活躍條目 ≤2^20、計入擴展量 ≤256 MiB（條目位元組 + 待處理節點攜帶的祖先鏈）、
  單次拉取 ≤2^18 個 blob 與 8 GiB blob 位元組；超限快速失敗，不會耗盡記憶體。
- 被覆寫的檔案在拉取期間被**移到** `.noa/pull-tmp/`，成功後刪除；失敗則改名還原。中斷殘留會在下次
  拉取開始時清掃，因此該目錄通常是空的。
- 若快照記錄的 author / message / workspace / parents 含 bearer，則拒絕該記錄（否則會被本機儲存並由
  `noa log` 列印）。

## verify 與帳本

`noa verify` 是驗證帳本的 CLI 寫入者：紀錄以 `verify.run/1` schema 附加到目前工作區的
智慧型代理日誌（JSONL，僅追加）。紀錄可攜帶 `hardware=<hw-id>` 綁定（配合工作區側的
硬體註冊表稽核）。

> 權威帳本在檔案側（`/mnt/work/verify-ledger/`）；CLI 寫入是 fail-open 雙寫——開放
> 寫入者不驗鏈是設計裁決，鏈校驗由讀取器完成。
