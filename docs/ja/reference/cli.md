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

## noa-server からのネイティブ pull

noa-server に `origin = manual` で登録されたリポジトリには git ミラーがありません。そのため
`clone` / `pull` / `push`（いずれも git サブプロセス）では到達できません。`--noa` を付けて
追加したリモートは、代わりにサーバー自身の読み取り API（`/api/v1/refs`、`/snapshots`、
`/tree/{hash}`、`/blob/{hash}`）を利用します：

```bash
noa remote add rsoc http://noa.example.com:3016/hed-rsoc-platform/master --noa
NOA_SERVER_TOKEN=<bearer> noa pull -r rsoc
NOA_SERVER_TOKEN=<bearer> noa fetch -r rsoc   # サーバーが知るすべての ref を一覧表示
```

- URL は `<server base>/<repo>/<branch>` です。最初のパスセグメントがリポジトリ、残りがブランチ
  です（ブランチには `/` を含められます）。
- `pull` は ref `<repo>/<branch>` を選び、無ければ `mirror/<repo>/<branch>` にフォールバック
  します。グローバルのスナップショット一覧をページ送りして目的のスナップショットを見つけ、すべての
  tree と blob をローカルオブジェクトストアへ取り込み（ハッシュ検証つき）、ファイルをワークスペースへ
  書き出し、`HEAD` ref と `default` ワークスペースの head をそのスナップショットへ進めます。
- bearer トークンは `NOA_SERVER_TOKEN`（フォールバックは `NOA_API_TOKEN`）から読み取られ、
  `.noa/config` には決して書き込まれません。
- スナップショットに存在するファイルだけを書き込みます。ディスク上にあってスナップショットに無いファイルは
  そのまま残します（これはマテリアライズであり、クリーンな checkout ではありません）。パス上にある
  シンボリックリンクは決して追跡も削除もされず、衝突するエントリが拒否されます。
- 拒否された pull は**ワークスペースのファイルを一切書き込みません**: すべてのパスは最初の書き込み前に
  検証され（ワークスペースの外、任意の深さの `.noa/` や `.git/` の中、`.`/`..` を含むツリーエントリは
  拒否されます）、途中で失敗した場合は pull が触れたものをすべて元に戻します。すでに `.noa/` を
  初期化し、取得したオブジェクトを格納している可能性はあります。
- `noa_empty` センチネルを指す ref はスナップショットのスキャンを省略し、何もマテリアライズしません。
  両方の head がセンチネルになります。
- この経路では `push` は利用できません。ミラーリポジトリは git リモート経由で従来どおり動作します。

- ref 名は完全一致で照合します。制御文字や空の `.`/`..` セグメントを含む異常な ref は警告つきで
  スキップされ、一覧全体を壊しません。実際に選択された ref は厳格に検証します。
- 作業量には上限があります: ツリーのネスト 256 階層、同時に保持するエントリ 2^20 件、計上される展開量
  256 MiB（エントリのバイト数 + 未処理ノードが保持する祖先チェーン）、1 回の pull で 2^18 個の blob と
  8 GiB の blob バイト数。超過時はメモリを食い尽くさず即座に失敗します。
- 上書きされるファイルは pull 中 `.noa/pull-tmp/` に**移動**され、成功時に削除されます。失敗時は
  リネームで戻します。中断の残骸は次の pull の開始時に掃除されるため、通常このディレクトリは空です。
- スナップショット記録の author / message / workspace / parents に bearer が含まれる場合は拒否します
  （そうでなければローカルに保存され `noa log` が表示してしまうため）。

## verify と台帳

`noa verify` は検証台帳の CLI ライターです: レコードは `verify.run/1` スキーマで、現在のワークスペースのエージェントログ（JSONL、追記専用）へ追記されます。レコードは `hardware=<hw-id>` のバインディングを運べます（ワークスペース側のハードウェアレジストリ監査と連携します）。

> 台帳の権威はファイル側（`/mnt/work/verify-ledger/`）にあります。CLI の書き込みはフェイルオープンの二重書き込みです——開けた書き手がチェーンを検証しないのは設計上の裁定であり、チェーンの検証は読み手側が行います。
