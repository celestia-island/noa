# Развёртывание

Форма развёртывания noa-server: один бинарник + одна база redb + systemd-юнит. Продакшн-инстансы
курируются malkuth.

## Три обязательных шага развёртывания

1. **Артефакт**: результат `cargo build --release --locked --bin noa-server` копируется на путь
   развёртывания (атомарная замена: сначала пишется `<bin>.new`, затем rename), sha256
   проверяется с обеих сторон;
2. **Проверка живости с повторами**: после запуска опрашивается `/api/v1/*` (401 = процесс жив и
   аутентификация работает);
3. **Откат**: сохраняется путь предыдущего артефакта; `mv` обратно + рестарт.

## Переменные окружения (конфиг класса A для загрузки → env-файл 0600)

| Переменная | Описание |
|---|---|
| `NOA_API_TOKEN` | стартовый токен администратора; **пустое / из одних пробелов — отказ запуска** |
| `NOA_MIRROR_ENABLED` | выключатель планировщика зеркалирования |
| `NOA_MIRROR_INTERVAL_SECS` | интервал волны (по умолчанию 900) |
| `NOA_MIRROR_SCRATCH_DIR` | корень scratch (например `/var/lib/noa/mirror-cache`) |
| `NOA_MIRROR_GH_TOKEN` | учётные данные на запись GitHub для обратного потока / canary (имя `token_env` по умолчанию) |
| `NOA_MIRROR_GH_TOKEN_ENV` | переопределяет имя переменной окружения с учётными данными (по умолчанию — предыдущая) |
| `AUTH_RELAY_ISSUER` | **Дверь входа (relay).** Центральный сайт входа (источник ретрансляции семейства). Задание любого `AUTH_RELAY_*` переключает консоль с карточки токена на карточку центрального входа.
| `AUTH_RELAY_CLIENT_ID` | id клиента этого экземпляра у источника |
| `AUTH_RELAY_CLIENT_SECRET` | необязательно; отсутствие = публичный клиент (тогда PKCE — единственное доказательство) |
| `AUTH_RELAY_REDIRECT_URL` | страница консоли, на которую источник возвращает браузер; её путь должен заканчиваться на `/callback` (консоль noa слушает `/oauth/callback`) |
| `AUTH_RELAY_AUTHORIZE_URL` / `_TOKEN_URL` / `_USERINFO_URL` | **обязательно**: noa не выполняет OIDC discovery — конечные точки authorize и token должны быть заданы явно, иначе сервер отказывается стартовать |
| `AUTH_RELAY_SCOPES` | через пробел, по умолчанию `openid profile email` |
| `AUTH_RELAY_RETURN_PARAM` | по умолчанию `return_to` |
| `AUTH_RELAY_RETURN_ORIGINS` | точные источники через запятую, на которые может указывать адрес возврата; никогда не пусто |
| `NOA_AUTH_RELAY_DEFAULT_ROLE` | роль, которую получает НОВАЯ relay-личность, когда таблица пользователей не пуста (`admin`\|`operator`\|`reader`, по умолчанию `reader`); первый relay-пользователь на пустой таблице становится `admin` |

Учётные данные попадают только на поверхность развёртывания (env 0600 / systemd LoadCredential),
никогда — в БД, git-дерево или документацию.

## Дверь входа (relay / token)

Дверь входа консоли имеет две формы, и какую именно — решает **сервер**, публикуя `LoginPolicy` kirino на `GET /api/auth/methods` (без аутентификации — браузер должен узнать дверь до того, как получит учётные данные):

- **token** (ни один `AUTH_RELAY_*` не задан): собственная карточка подключения консоли — адрес сервера + токен, выданный администратором (`users.create`). Документ — `local` с каналом пароля.
- **relay** (`AUTH_RELAY_*` задан): семейная карточка центрального входа — ОДНА строка «Celestia» на `HkLoginFlow` hikari, в точности как на a.celestia.world и других relay-консолях. Документ — `relay` (`password: false`, без методов, `relay: { entry, return_param }`).

Ход браузера в relay: клик отправляет браузер на собственный вход сервера `GET /api/auth/relay/begin?return_to=<путь консоли>` (только пути того же источника), который паркует одноразовый `state` + PKCE S256 verifier + nonce на сервере, привязывает попытку к этому браузеру через HttpOnly cookie `noa_oauth_flow` и перенаправляет на authorize-эндпоинт центрального сайта. Центральный сайт возвращает браузер на SPA-маршрут консоли `GET /oauth/callback?code=…&state=…` (`AUTH_RELAY_REDIRECT_URL`; статический входной портал отвечает на него бандлом). Эта страница вызывает API-грань `GET /api/auth/relay/callback` (cookie привязки едет с ней), которая тратит state, проверяет привязку, обменивает код и читает личность — всё это ядро протокола kirino, ничего handwritten — отображает её на строку пользователя с ключом из локальной части письма, гарантированного relay, и отвечает выданным токеном реестра и путём посадки.

- Три маршрута живут ВНЕ bearer-слоя, рядом с `/api/health`; любой другой маршрут сохраняет bearer-стену. `/api/health` сообщает позу как `"auth": "relay" | "token"`.
- **Роли**: первая relay-личность на ПУСТОЙ таблице пользователей стартует как `admin`; каждая следующая берёт `NOA_AUTH_RELAY_DEFAULT_ROLE` (по умолчанию `reader`). Существующая строка сохраняет роль при повторных входах (токен ротируется). `NOA_API_TOKEN` остаётся машинной учётной записью.
- НЕПОЛНАЯ relay-конфигурация — это ошибка запуска с именем переменной — никогда не тихий откат к карточке токена.
- Статический входной портал должен отдавать `/oauth/callback` бандлом консоли (SPA-fallback vhost nginx уже так делает) и проксировать `/api/` на noa-server; cookie привязки нуждается в `X-Forwarded-Proto: https` от прокси, чтобы нести `Secure`.

## Content-Security-Policy

Консоль поставляет базовую CSP как `<meta http-equiv>` в своём каркасе (`packages/webui/index.html`, закреплено `src/csp.test.ts`):

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'
```

- Консоль — **только same-origin** (свои `/assets`, `/api` для REST и WebSocket, favicon), поэтому каждая директива — `'self'`; в сборке нет инлайн-блоков script/style, поэтому `script-src` строгий.
- `style-src` сохраняет `'unsafe-inline'` ради трёх образцов меток, задающих атрибут `style` из скрипта (`LabelCreateForm`, `LabelsView`, `MrLabels`); это единственный токен `unsafe-` в политике.
- `connect-src 'self'` покрывает same-origin WebSocket-дозвон (CSP3 сопоставляет self-origin с повышенной схемой для `ws:`/`wss:`).

**Половина заголовка (развёртывание).** Meta-тег не может нести `frame-ancestors` (и игнорирует `report-uri`/`sandbox`), поэтому reverse-proxy перед консолью добавляет полный заголовок — meta остаётся базой на случай развёртывания, которое его забыло. Vhost nginx на daemon (`location /`, отдающая статический bundle):

```nginx
# внутри блока server, отдающего консоль, только в статической location (location proxy_pass /api/ — ответ самого сервера, CSP не нужен):
add_header Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'" always;
add_header X-Content-Type-Options "nosniff" always;
add_header Referrer-Policy "strict-origin-when-cross-origin" always;
```

`nginx -t && nginx -s reload`; затем в браузере на `https://noa.celestia.world/`: карточка входа рендерится со стилями, в консоли DevTools нет "Refused to …", вход приводит на дашборд (RPC WebSocket handshake прошёл — `connect-src` пройден), документ никем не фреймится (`frame-ancestors`). Откат: убрать две строки `add_header` и перечитать; база meta остаётся в bundle.

## systemd-юнит

```ini
[Service]
EnvironmentFile=/etc/noa/noa-server.env
ExecStart=/usr/local/bin/noa-server --host 0.0.0.0 --port 3016
Restart=on-failure
```

- Слушает `0.0.0.0` (конвенция family-узлов: bearer-аутентификация на всех маршрутах + применение
  роли на запись — безопасная поверхность экспозиции);
- После изменения env: `systemctl daemon-reload && systemctl restart`; проверьте, что
  `tr '\0' '\n' < /proc/$MAINPID/environ` содержит новые ключи;
- Продакшн-инстансы курируются malkuth (перед работой с путями развёртывания возьмите claim на
  эксклюзивность развёртывания).

## Порты и домены

Выделение портов живёт в реестре рабочего пространства (`_ledger/ports-and-domains.md`);
продакшн-инстанс — 3016, поверх — nginx-вход с терминированием TLS.

## Несколько инстансов

redb — однофайловое хранилище: один инстанс — один файл базы. Несколько инстансов = несколько
каталогов, несколько портов (например, двухинстансный режим `chest-demo` + продакшн-chest);
перенос конфигурации между инстансами идёт через RPC import / export, никогда — копированием
конфиг-файлов.

## Резервное копирование и восстановление

Всё состояние сервера = файл redb + scratch-каталог + env (учётные данные **намеренно исключены** —
восстановление учётных данных это повторное размещение, а не копирование).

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

Восстановление сначала проверяет sha256 каждого артефакта (наполовину повреждённая резервная
копия не записывает ни одного файла); существующий scratch сохраняется (он может опережать —
следующая волна сверит). **Критерий приёмки — учение**: выгрузка → восстановление на другой
машине → запуск → сверка. Рекомендуется systemd-timer для регулярных выгрузок.

## Проверка после развёртывания

```bash
# Auth and readiness
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3016/api/v1/prs   # expect 401
# Mirror wave
curl -X POST -H "Authorization: Bearer $T" -H "Content-Type: application/json" \
  -d '{"job":"noa"}' http://127.0.0.1:3016/api/v1/mirror/run               # expect 202
```

Детали зеркалирования и семантика обратного потока: см.
[Зеркалирование и обратный поток](../guide/mirror.md).