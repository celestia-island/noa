# デプロイ

noa-server のデプロイ形態: 単一バイナリ + 単一 redb データベース + 1 つの systemd ユニット。本番インスタンスは malkuth が監督します。

## デプロイの三点セット

1. **成果物**: `cargo build --release --locked --bin noa-server` の出力をデプロイパスへコピーします（アトミック置換: まず `<bin>.new` に書いてから rename）。両側で sha256 を検証します
2. **health リトライ**: 起動後に `/api/v1/*` をポーリングします（401 = プロセスが生きていて認証が効いている証拠です）
3. **ロールバック**: 前の成果物パスを残しておき、`mv` で戻して再起動します

## 環境変数（A 類ブートストラップ設定 → 0600 の env ファイル）

| 変数 | 説明 |
|---|---|
| `NOA_API_TOKEN` | ブートストラップ管理者トークン。**空・空白のみは起動を拒否します** |
| `NOA_MIRROR_ENABLED` | ミラースケジューリングのスイッチ |
| `NOA_MIRROR_INTERVAL_SECS` | ウェーブ間隔（デフォルト 900） |
| `NOA_MIRROR_SCRATCH_DIR` | スクラッチのルート（例: `/var/lib/noa/mirror-cache`） |
| `NOA_MIRROR_GH_TOKEN` | 還流 / カナリア用の GitHub 書き込み認証情報（デフォルトの `token_env` 名） |
| `NOA_MIRROR_GH_TOKEN_ENV` | 認証情報を保持する環境変数名を上書きします（デフォルトは上の行） |
| `AUTH_RELAY_ISSUER` | **ログインドア（relay）。** 中央ログインサイト（ファミリーのリレー源）。いずれかの `AUTH_RELAY_*` を設定すると、コンソールはトークンカードから中央ログインカードに切り替わります。
| `AUTH_RELAY_CLIENT_ID` | リレー源に登録したこのインスタンスのクライアント id |
| `AUTH_RELAY_CLIENT_SECRET` | 任意。省略時 = パブリッククライアント（PKCE が唯一の証明） |
| `AUTH_RELAY_REDIRECT_URL` | リレー源がブラウザを戻すコンソールの着地ページ。パスは `/callback` で終わる必要があります（noa のコンソールは `/oauth/callback` を待ち受けます） |
| `AUTH_RELAY_AUTHORIZE_URL` / `_TOKEN_URL` / `_USERINFO_URL` | **必須**。noa は OIDC discovery を行いません。authorize と token のエンドポイントを明示しないとサーバーは起動を拒否します |
| `AUTH_RELAY_SCOPES` | 空白区切り。既定 `openid profile email` |
| `AUTH_RELAY_RETURN_PARAM` | 既定 `return_to` |
| `AUTH_RELAY_RETURN_ORIGINS` | 戻り先として許される完全なオリジンのカンマ区切り。空にできません |
| `NOA_AUTH_RELAY_DEFAULT_ROLE` | ユーザーテーブルが空でないときに新しい relay 身元が得る役割（`admin`\|`operator`\|`reader`、既定 `reader`）。空テーブルの最初の relay ユーザーは `admin` になります |

認証情報はデプロイ面（0600 の env / systemd LoadCredential）にだけ置かれます。DB・git ツリー・文書に置くことは決してありません。

## ログインドア（relay / token）

コンソールのサインインドアには 2 つの形があり、どちらかは**サーバー**が決めて `GET /api/auth/methods`（未認証 — ブラウザは資格情報を持つ前にドアを知る必要がある）で kirino の `LoginPolicy` として公開します：

- **token**（`AUTH_RELAY_*` 未設定）：コンソール独自の接続カード — サーバーアドレス + 管理者が発行したトークン（`users.create`）。ドキュメントは `local`、パスワードチャネル付き。
- **relay**（`AUTH_RELAY_*` 設定済み）：ファミリーの中央ログインカード — hikari の `HkLoginFlow` に「Celestia」行が 1 つだけ。a.celestia.world など他の relay コンソールとまったく同じカード。ドキュメントは `relay`（`password: false`、methods なし、`relay: { entry, return_param }`）。

relay のブラウザ工程：クリックはブラウザをサーバー自身の入口 `GET /api/auth/relay/begin?return_to=<コンソールのパス>`（同一オリジンのパスのみ）へ送ります。サーバーは一時的な `state` + PKCE S256 verifier + nonce を保持し、HttpOnly の `noa_oauth_flow` Cookie でこのブラウザに試行を紐付け、中央サイトの authorize エンドポイントへリダイレクトします。中央サイトはブラウザをコンソールの SPA 着地ルート `GET /oauth/callback?code=…&state=…`（`AUTH_RELAY_REDIRECT_URL`。静的フロントドアが bundle で応答）へ戻します。そのページは API 面 `GET /api/auth/relay/callback` を fetch し（バインド Cookie は同梱）、API 面は state を消費し、バインドを検証し、コードを交換して身元を読み取ります — すべて kirino のプロトコルコア、手書きは一切なし — relay が保証したメールのローカル部分をキーにユーザー行へ写像し、発行したレジストリトークンと着地パスを返します。

- 3 つのルートは `/api/health` と同じく bearer 層の**外**に置かれ、他のすべてのルートは bearer の壁を保ちます。`/api/health` は姿勢を `"auth": "relay" | "token"` で報告します。
- **役割**：空のユーザーテーブルにおける最初の relay 身元は `admin` としてブートストラップされ、それ以降は `NOA_AUTH_RELAY_DEFAULT_ROLE`（既定 `reader`）を取ります。既存の行は再ログインでも役割を保ちます（トークンはローテーション）。`NOA_API_TOKEN` は引き続きマシン資格情報です。
- **不完全な** relay 設定は変数名を示す起動エラーです — トークンカードへ黙って退化することは決してありません。
- 静的フロントドアは `/oauth/callback` をコンソール bundle で応答し（nginx vhost の SPA フォールバックが既にそうしています）、`/api/` を noa-server へプロキシする必要があります。バインド Cookie が `Secure` を持つにはプロキシからの `X-Forwarded-Proto: https` が必要です。

## Content-Security-Policy

コンソールはスケルトンに CSP 基線を `<meta http-equiv>` として同梱します（`packages/webui/index.html`、`src/csp.test.ts` が固定）：

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'
```

- コンソールは**同一生成元のみ**（自前の `/assets`、`/api`（REST と WebSocket）、favicon）なので全指令 `'self'`。ビルドにインライン script/style ブロックはなく、`script-src` は厳格です。
- `style-src` はスクリプトから `style` 属性を設定する 3 つのラベル見本（`LabelCreateForm`、`LabelsView`、`MrLabels`）のため `'unsafe-inline'` を保持；ポリシー内で唯一の `unsafe-` です。
- `connect-src 'self'` は同一生成元の WebSocket ダイヤルをカバーします（CSP3 は `ws:`/`wss:` にスキーム昇格後の self origin で一致）。

**ヘッダ半分（デプロイ側）。** meta タグは `frame-ancestors` を運べず（`report-uri`/`sandbox` も無視）、コンソール前のリバースプロキシが完全なヘッダを追加します——meta は付け忘れたデプロイの基線として残します。daemon nginx vhost（静的バンドルを配る `location /`）：

```nginx
# コンソールを配る server ブロック内、静的 location のみ（/api/ の proxy_pass location はサーバー自身の応答で CSP 不要）：
add_header Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'" always;
add_header X-Content-Type-Options "nosniff" always;
add_header Referrer-Policy "strict-origin-when-cross-origin" always;
```

`nginx -t && nginx -s reload`；その後ブラウザで `https://noa.celestia.world/`：サインインカードがスタイル付きで描画され、DevTools に "Refused to …" がなく、サインインでダッシュボードに着地（RPC WebSocket が升级——`connect-src` 通過）、文書はフレーム化されない（`frame-ancestors`）。ロールバック：`add_header` の 2 行を削って reload；meta 基線はバンドルに残ります。

## systemd ユニット

```ini
[Service]
EnvironmentFile=/etc/noa/noa-server.env
ExecStart=/usr/local/bin/noa-server --host 0.0.0.0 --port 3016
Restart=on-failure
```

- `0.0.0.0` でリッスンします（family-node の慣習: 全ルートの Bearer 認証 + 書き込みロールの強制により、安全な露出面になります）
- env 変更後: `systemctl daemon-reload && systemctl restart`。`tr '\0' '\n' < /proc/$MAINPID/environ` に新しいキーが含まれることを確認します
- 本番インスタンスは malkuth の監督下にあります（デプロイパスに手を入れる前にデプロイ独占の claim を取得してください）

## ポートとドメイン

ポートの割り当てはワークスペース台帳（`_ledger/ports-and-domains.md`）にあります。本番は 3016 で、その上に nginx のフロントドアが TLS 終端を行います。

## 複数インスタンス

redb は単一ファイルストアです——1 インスタンスに 1 つのデータベースファイル。複数インスタンス = 複数ディレクトリ + 複数ポート（例: `chest-demo` と本番 chest の二重インスタンスモード）。インスタンス間の設定移送は RPC import / export を通します。設定ファイルのコピーは決して行いません。

## バックアップと復元

サーバーの状態全体 = redb ファイル + スクラッチディレクトリ + env です（認証情報は**意図的に除外されます**——認証情報の復元は再設定であって、コピーではありません）。

```bash
# export (admin; live is fine — the write lock makes the copy consistent)
curl -X POST -H "Authorization: Bearer $ADMIN" -H "Content-Type: application/json" \
  -d '{"out": "/srv/noa-backup/nightly"}' \
  http://127.0.0.1:3016/api/v1/admin/export

# artifacts: noa.redb (consistent snapshot) + {job}.bundle (cloneable per-repo
# file) + manifest.json (sha256)

# restore (offline — restore before the database ever opens)
noa-server --db-path /new/noa.redb --import-state /srv/noa-backup/nightly --port 3016
```

復元はまずすべての成果物の sha256 を検証します（半分壊れたバックアップは 1 ファイルも書き込みません）。既存のスクラッチは保持されます（進んでいる可能性があり、次のウェーブで照合されます）。**受け入れの基準はリハーサルです**: エクスポート → 別マシンで復元 → 起動して照合。定期エクスポートには systemd timer を推奨します。

## デプロイ後の検証

```bash
# Auth and readiness
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3016/api/v1/prs   # expect 401
# Mirror wave
curl -X POST -H "Authorization: Bearer $T" -H "Content-Type: application/json" \
  -d '{"job":"noa"}' http://127.0.0.1:3016/api/v1/mirror/run               # expect 202
```

ミラーの詳細と還流のセマンティクス: [ミラーと還流](../guide/mirror.md) を参照。