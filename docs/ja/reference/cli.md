# CLI リファレンス

`noa` はワークスペース側のコマンドラインエントリポイントです（clap 派生。実際のシグネチャは `noa --help` で確認してください）。すべてのコマンドは `noa init` で初期化されたリポジトリ内で動作します。

## コマンド一覧

| コマンド | 目的 |
|---|---|
| `noa init` | 現在のディレクトリを noa リポジトリとして初期化する（`.noa` メタデータディレクトリを作成） |
| `noa status` | 現在のワークスペースの状態: head、未コミットの変更、ワークスペース一覧 |
| `noa log` | 現在のワークスペースのスナップショット履歴（切り詰めレンダリング + 親チェーンの辿り） |
| `noa snapshot` | スナップショット操作（作成 / 検査） |
| `noa workspace` | ワークスペース管理: `workspace create <name>`（エージェントごとの隔離）、切り替え、一覧 |
| `noa remote` | リモート管理（add / set-url / list） |
| `noa push` / `noa pull` / `noa fetch` / `noa clone` | リモートとの同期（git 互換のセマンティクス） |
| `noa resolve <path>` | ネストしたパスを tree エントリへ解決する |
| `noa coauthor` | コミットに共同作成者を付与する（エージェント協働の帰属） |
| `noa hook` | リポジトリフックの管理（センチネルマーク付き。既存フックを安全に上書き） |
| `noa verify` | 現在のワークスペースのエージェントログへ `verify.run/1` レコードを追記する（stdin または `--file` で JSON）——検証台帳の CLI ライター |
| `noa sync` | sync 操作 |
| `noa storage` | ストレージバックエンドの操作 |
| `noa pr` | PR ライフサイクル（forge 非依存）: `pr create` / `pr list` / `pr diff` など |

## ワークスペース隔離のワークフロー

```bash
noa init
noa workspace create agent-a      # agent A's isolated workspace
# … edit inside the workspace …
noa snapshot -m "agent-a's changes"
noa log                           # sees only this workspace's parent chain
```

複数のエージェントがそれぞれ `workspace create` を実行すれば、互いの head も内容も見えません——これが noa と伝統的なブランチワークフローの根本的な違いです: 隔離の単位は ref ではなくワークスペースです。

## サーバーとの連携

CLI の push/pull/fetch/clone はサーバーの `/git/*` スマートプロトコルと相互運用します（同じ git 互換のセマンティクス）。認証付きリモートに対しては、`NOA_GIT_USER` + `NOA_GIT_PASS` 環境変数から認証情報を注入します（clone/push/pull のいずれにも注入。トークンは転送にのみ使われ、**`.git/noa/config` には決して書き込まれません**）。リモートを noa-server に向けると:

```bash
noa remote add origin http://noa.example.com:3016/git/noa
noa push origin master
```

push は receive-pack を通り、認証済みのアイデンティティを必要とします（トークンがパスワードを兼ねます。ロールは書き込み可能でなければなりません）。`noa push` が公開するのは**現在のワークスペースのスナップショット**である点に注意してください（クライアント側で `[noa export]` git コミットへシリアライズされます）——編集したらまず `noa snapshot create` を実行してから push してください。スナップショット化していない変更をそのまま push すると、古いスナップショットが公開されます。

## noa-server のデータ層

noa-server に `origin = manual` で登録されたリポジトリには git ミラーがないため、git ベースの経路では
到達できません。その内容はサーバー自身の読み取り API（`/api/v1/refs`、`/snapshots`、`/tree/{hash}`、
`/blob/{hash}`）が提供します。この変更は**ライブラリ**を追加するもので、CLI コマンドは追加しません。
ワークスペース CLI（`remote add --noa`、`fetch`、`pull`）はスタックされた物化変更にあります。

`libnoa::remote::pull_plan_from_server(root, server_base, token, repo, branch)` はスナップショット全体の
tree と blob をローカルオブジェクトストアへ取り込み、メモリ上の `PullPlan` を返します
（**スナップショットの内容ファイルは書きません**。`.noa/` を初期化し、`.gitignore` を作成/更新することがあります）。bearer は呼び出し側が明示的に渡します（ここで環境から
読むことはなく、保存もしません）。

- `(repo, branch)` は ref `<repo>/<branch>` を選び、無ければ `mirror/<repo>/<branch>` にフォールバックします。
- 名前は完全一致で照合し、制御文字・空の `.`/`..` セグメント・128 バイト超の ref は**警告つきでスキップ**します。
- 作業量は有界です: ネスト 256 階層、同時保持 2^20 件、計上される展開量 256 MiB（祖先チェーンと二重に
  保持されるリーフパスを含む）、2^18 個の blob、8 GiB の blob バイト数。
- スナップショット記録の `author` / `message` / `workspace` / `parents` に bearer があれば**拒否**します。
- 返す値はすべてモジュール境界でマスクされます。リーフパスに bearer を含む計画は（パスがエラーに
  現れるため）マスクせず**拒否**します。

## verify と台帳

`noa verify` は検証台帳の CLI ライターです: レコードは `verify.run/1` スキーマで、現在のワークスペースのエージェントログ（JSONL、追記専用）へ追記されます。レコードは `hardware=<hw-id>` のバインディングを運べます（ワークスペース側のハードウェアレジストリ監査と連携します）。

> 台帳の権威はファイル側（`/mnt/work/verify-ledger/`）にあります。CLI の書き込みはフェイルオープンの二重書き込みです——開けた書き手がチェーンを検証しないのは設計上の裁定であり、チェーンの検証は読み手側が行います。
