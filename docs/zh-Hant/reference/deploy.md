# 部署

noa-server 的部署形態：單一執行檔 + 單一 redb 資料庫 + systemd 單元。正式環境實例由 malkuth
監管。

## 部署三件套

1. **產物**：`cargo build --release --locked --bin noa-server` 的產物複製到部署路徑
   （原子替換：先寫 `<bin>.new` 再 rename），雙側以 sha256 核對；
2. **health 重試**：啟動後輪詢 `/api/v1/*`（401 = 行程存活且驗證正常運作）；
3. **回滾**：保留上一版產物路徑，以 `mv` 回退 + 重新啟動。

## 環境變數（A 類引導設定 → 0600 env 檔案）

| 變數 | 說明 |
|---|---|
| `NOA_API_TOKEN` | 引導 admin token；**空值/全空白拒絕啟動** |
| `NOA_MIRROR_ENABLED` | 鏡像排程開關 |
| `NOA_MIRROR_INTERVAL_SECS` | 波次間隔（預設 900） |
| `NOA_MIRROR_SCRATCH_DIR` | scratch 根目錄（如 `/var/lib/noa/mirror-cache`） |
| `NOA_MIRROR_GH_TOKEN` | 回流 / canary 的 GitHub 寫入憑證（token_env 預設名） |
| `NOA_MIRROR_GH_TOKEN_ENV` | 覆寫憑證的環境變數名（預設即上者） |
| `AUTH_RELAY_ISSUER` | **登入門（relay）。** 中央登入站（家族的轉接源）。設定任一 `AUTH_RELAY_*` 即把主控台從 token 卡切換為中央登入卡。
| `AUTH_RELAY_CLIENT_ID` | 本實例在轉接源登記的用戶端 id |
| `AUTH_RELAY_CLIENT_SECRET` | 可選；缺省 = 公公用戶端（則 PKCE 是唯一的證明） |
| `AUTH_RELAY_REDIRECT_URL` | 轉接源把瀏覽器送回的主控台落地頁；其路徑必須以 `/callback` 結尾（noa 主控台監聽 `/oauth/callback`） |
| `AUTH_RELAY_AUTHORIZE_URL` / `_TOKEN_URL` / `_USERINFO_URL` | **必填**：noa 不做 OIDC discovery——authorize 與 token 端點必須明確給出，否則伺服器拒絕啟動 |
| `AUTH_RELAY_SCOPES` | 空格分隔，預設 `openid profile email` |
| `AUTH_RELAY_RETURN_PARAM` | 預設 `return_to` |
| `AUTH_RELAY_RETURN_ORIGINS` | 逗號分隔的精確來源，返回位址只可指向其中之一；不可為空 |
| `NOA_AUTH_RELAY_DEFAULT_ROLE` | 使用者表非空時新 relay 身分取得的角色（`admin`\|`operator`\|`reader`，預設 `reader`）；空表上的第一位 relay 使用者引導為 `admin` |

憑證只進部署面（0600 env / systemd LoadCredential），永不進 DB、git 樹或文件。

## 登入門（relay / token）

主控台的登入門有兩種形態，由**伺服器**決定並透過 `GET /api/auth/methods`（未鑑權——瀏覽器必須先知道門再持有憑據）發布 kirino 的 `LoginPolicy`：

- **token**（未設定 `AUTH_RELAY_*`）：主控台自帶的連接卡——伺服器位址 + 管理員簽發的 token（`users.create`）。文件為 `local`，帶密碼頻道。
- **relay**（設定了 `AUTH_RELAY_*`）：家族的中央登入卡——hikari `HkLoginFlow` 上僅一行「Celestia」，與 a.celestia.world 及其它 relay 主控台完全一致。文件為 `relay`（`password: false`、無 methods、`relay: { entry, return_param }`）。

relay 瀏覽器回合：點擊把瀏覽器送到伺服器自己的入口 `GET /api/auth/relay/begin?return_to=<主控台路徑>`（只接受同源路徑），伺服器寄存一次性 `state` + PKCE S256 verifier + nonce、用 HttpOnly `noa_oauth_flow` cookie 把本次嘗試綁定到本瀏覽器，並重定向到中央站的 authorize 端點。中央站把瀏覽器送回主控台的 SPA 落地路由 `GET /oauth/callback?code=…&state=…`（`AUTH_RELAY_REDIRECT_URL`；靜態前門以 bundle 應答）。該頁以 fetch 呼叫 API 面 `GET /api/auth/relay/callback`（綁定 cookie 隨行），後者花掉 state、比對綁定、換碼並讀取身分——全部是 kirino 的協定核，沒有任何手寫——再按 relay 擔保的信箱本地部分映射到使用者行，答以簽發的登錄表 token 與落地路徑。

- 三條路由與 `/api/health` 一樣掛在 bearer 層**之外**；其餘所有路由保持 bearer 牆。`/api/health` 以 `"auth": "relay" | "token"` 回報姿態。
- **角色**：空使用者表上的第一位 relay 身分引導為 `admin`；之後每位取 `NOA_AUTH_RELAY_DEFAULT_ROLE`（預設 `reader`）。既有行在重複登入時保留角色（token 輪換）。`NOA_API_TOKEN` 仍是機器憑據。
- **不完整**的 relay 設定是啟動錯誤並點名變數——絕不悄悄退回 token 卡。
- 靜態前門須以主控台 bundle 應答 `/oauth/callback`（nginx vhost 的 SPA fallback 已如此），並把 `/api/` 反代到 noa-server；綁定 cookie 需要代理傳入 `X-Forwarded-Proto: https` 才會帶 `Secure`。

## Content-Security-Policy

主控台在骨架裡带一份 CSP 基線（`packages/webui/index.html` 的 `<meta http-equiv>`，由 `src/csp.test.ts` 钉住）：

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'
```

- 主控台**只有同源**（自己的 `/assets`、`/api`（REST 与 WebSocket）、favicon），所以每条指令都是 `'self'`；建置產物没有内联 script/style 块，`script-src` 可以是嚴格的。
- `style-src` 保留 `'unsafe-inline'`，為了三處从脚本設定 `style` 属性的標籤色塊（`LabelCreateForm`、`LabelsView`、`MrLabels`）；它是策略裡唯一的 `unsafe-`。
- `connect-src 'self'` 覆蓋同源 WebSocket 撥號（CSP3 对 `ws:`/`wss:` 按方案升级后的 self origin 比對）。

**头部一半（部署侧）。** meta 标签不能承载 `frame-ancestors`（且忽略 `report-uri`/`sandbox`），所以主控台前的反向代理加完整回應標頭——meta 作為任何忘了配头的部署的基線保留。daemon nginx vhost（服务静态 bundle 的 `location /`）：

```nginx
# 在服务主控台的 server 块裡、仅静态 location（/api/ 的 proxy_pass location 是服务器自己的回答，不需要 CSP）：
add_header Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'" always;
add_header X-Content-Type-Options "nosniff" always;
add_header Referrer-Policy "strict-origin-when-cross-origin" always;
```

`nginx -t && nginx -s reload`；然后在瀏覽器打开 `https://noa.celestia.world/`：登入卡有樣式地渲染、DevTools 主控台没有 "Refused to …"、登入后落到儀表板（RPC WebSocket 升级成功——`connect-src` 通过）、文档不可被嵌框（`frame-ancestors`）。回滾：删掉两行 `add_header` 并 reload；meta 基線仍在 bundle 裡。

## systemd 單元

```ini
[Service]
EnvironmentFile=/etc/noa/noa-server.env
ExecStart=/usr/local/bin/noa-server --host 0.0.0.0 --port 3016
Restart=on-failure
```

- 監聽 `0.0.0.0`（家族節點慣例：所有路由皆需 bearer + 可寫角色強制執行，暴露面安全）；
- 改 env 後執行 `systemctl daemon-reload && systemctl restart`；驗證
  `tr '\0' '\n' < /proc/$MAINPID/environ` 含新鍵；
- 正式環境實例由 malkuth 監管（改動部署路徑前先走認領獨佔）。

## 連接埠與網域

連接埠分配見 workspace 帳本（`_ledger/ports-and-domains.md`）；正式環境實例為 3016，nginx
入口在其上做 TLS 終結。

## 多實例

redb 是單檔資料庫——一個實例一個資料庫檔案。多實例 = 多目錄多連接埠（如 `chest-demo` 與
正式環境 chest 的雙實例模式）；跨實例的設定搬運走 RPC import / export，不複製設定檔。

## 備份與還原

伺服器全部狀態 = redb 檔案 + scratch 目錄 + env（憑證**刻意排除**——還原憑證是重新設定，不是複製）。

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

還原會先校驗全部產物的 sha256（半損的備份一個檔案都不落位）；既有的 scratch 會保留（可能領先，下一波對帳）。**驗收 = 還原演練**：匯出 → 異機還原 → 起服 → jobs/儲存庫目錄/波次明細對帳。建議以 systemd timer 定時匯出。

## 部署後核驗

```bash
# Auth and readiness
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3016/api/v1/prs   # expect 401
# Mirror wave
curl -X POST -H "Authorization: Bearer $T" -H "Content-Type: application/json" \
  -d '{"job":"noa"}' http://127.0.0.1:3016/api/v1/mirror/run               # expect 202
```

鏡像細節與回流語意見[鏡像與回流](../guide/mirror.md)。