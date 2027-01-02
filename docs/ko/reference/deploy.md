# 배포

noa-server의 배포 형태: 바이너리 하나 + redb 데이터베이스 하나 + systemd
유닛. 프로덕션 인스턴스는 malkuth가 관리합니다.

## 배포 3종 세트

1. **산출물**: `cargo build --release --locked --bin noa-server` 결과물을
   배포 경로로 복사합니다(원자적 교체: 먼저 `<bin>.new`로 쓰고 rename),
   양쪽에서 sha256을 검증합니다;
2. **health 재시도**: 시작 후 `/api/v1/*`를 폴링합니다(401 = 프로세스
   생존 + 인증 동작);
3. **롤백**: 이전 산출물 경로를 유지합니다; `mv`로 되돌리고 + 재시작합니다.

## 환경 변수 (A 클래스 부트스트랩 설정 → 0600 env 파일)

| 변수 | 설명 |
|---|---|
| `NOA_API_TOKEN` | 부트스트랩 관리자 토큰; **빈 값 / 공백뿐이면 시작 거부** |
| `NOA_MIRROR_ENABLED` | 미러 스케줄링 스위치 |
| `NOA_MIRROR_INTERVAL_SECS` | 웨이브 간격 (기본 900) |
| `NOA_MIRROR_SCRATCH_DIR` | 스크래치 루트 (예: `/var/lib/noa/mirror-cache`) |
| `NOA_MIRROR_GH_TOKEN` | 백플로우 / 카나리용 GitHub 쓰기 자격 증명 (기본 `token_env` 이름) |
| `NOA_MIRROR_GH_TOKEN_ENV` | 자격 증명을 담는 env 변수 이름을 재정의 (기본은 위 행) |
| `AUTH_RELAY_ISSUER` | **로그인 문(relay).** 중앙 로그인 사이트(가족의 릴레이 소스). `AUTH_RELAY_*` 중 하나라도 설정하면 콘솔이 토큰 카드에서 중앙 로그인 카드로 전환됩니다.
| `AUTH_RELAY_CLIENT_ID` | 릴레이 소스에 등록한 이 인스턴스의 클라이언트 id |
| `AUTH_RELAY_CLIENT_SECRET` | 선택. 생략 시 = 공개 클라이언트(PKCE가 유일한 증명) |
| `AUTH_RELAY_REDIRECT_URL` | 릴레이 소스가 브라우저를 되돌려 보내는 콘솔 착지 페이지. 경로는 `/callback`으로 끝나야 합니다(noa 콘솔은 `/oauth/callback`을 대기) |
| `AUTH_RELAY_AUTHORIZE_URL` / `_TOKEN_URL` / `_USERINFO_URL` | **필수.** noa는 OIDC discovery를 하지 않습니다. authorize와 token 엔드포인트를 명시하지 않으면 서버가 기동을 거부합니다 |
| `AUTH_RELAY_SCOPES` | 공백 구분, 기본 `openid profile email` |
| `AUTH_RELAY_RETURN_PARAM` | 기본 `return_to` |
| `AUTH_RELAY_RETURN_ORIGINS` | 돌아갈 주소로 허용되는 정확한 origin의 쉼표 구분. 비워 둘 수 없습니다 |
| `NOA_AUTH_RELAY_DEFAULT_ROLE` | 사용자 테이블이 비어 있지 않을 때 새 relay 정체가 받는 역할(`admin`\|`operator`\|`reader`, 기본 `reader`). 빈 테이블의 첫 relay 사용자는 `admin`으로 부트스트랩됩니다 |

자격 증명은 배포 평면(0600 env / systemd LoadCredential)에만 존재하며,
DB, git 트리, 문서에는 절대 들어가지 않습니다.

## 로그인 문(relay / token)

콘솔의 로그인 문에는 두 가지 형태가 있으며, 어느 쪽인지는 **서버가** 결정해 `GET /api/auth/methods`(미인증 — 브라우저는 자격 증명을 갖기 전에 문을 알아야 함)에서 kirino의 `LoginPolicy`로 게시합니다:

- **token**(`AUTH_RELAY_*` 미설정): 콘솔 자체 연결 카드 — 서버 주소 + 관리자가 발급한 토큰(`users.create`). 문서는 `local`, 비밀번호 채널 포함.
- **relay**(`AUTH_RELAY_*` 설정): 가족의 중앙 로그인 카드 — hikari `HkLoginFlow` 위에 「Celestia」 행 하나. a.celestia.world 등 다른 relay 콘솔과 완전히 같은 카드. 문서는 `relay`(`password: false`, methods 없음, `relay: { entry, return_param }`).

relay 브라우저 단계: 클릭은 브라우저를 서버 자체 입구 `GET /api/auth/relay/begin?return_to=<콘솔 경로>`(동일 출처 경로만)로 보냅니다. 서버는 일회용 `state` + PKCE S256 verifier + nonce를 보관하고, HttpOnly `noa_oauth_flow` Cookie로 이 브라우저에 시도를 묶고, 중앙 사이트의 authorize 엔드포인트로 리디렉션합니다. 중앙 사이트는 브라우저를 콘솔의 SPA 착지 라우트 `GET /oauth/callback?code=…&state=…`(`AUTH_RELAY_REDIRECT_URL`; 정적 앞문이 bundle로 응답)로 되돌립니다. 그 페이지는 API 면 `GET /api/auth/relay/callback`을 fetch하고(바인딩 Cookie 동반), API 면은 state를 소비하고 바인딩을 검증하며 코드를 교환해 정체를 읽습니다 — 모두 kirino의 프로토콜 코어, 수작성 없음 — relay가 보증한 이메일의 로컬 부분을 키로 사용자 행에 매핑하고, 발급된 레지스트리 토큰과 착지 경로를 응답합니다.

- 세 라우트는 `/api/health`와 마찬가지로 bearer 층 **바깥**에 있으며, 나머지 모든 라우트는 bearer 벽을 유지합니다. `/api/health`는 자세를 `"auth": "relay" | "token"`로 보고합니다.
- **역할**: 빈 사용자 테이블의 첫 relay 정체는 `admin`으로 부트스트랩되고, 이후는 `NOA_AUTH_RELAY_DEFAULT_ROLE`(기본 `reader`)를 받습니다. 기존 행은 재로그인에서 역할을 유지합니다(토큰은 교체). `NOA_API_TOKEN`은 여전히 기계 자격 증명입니다.
- **불완전한** relay 설정은 변수를 지적하는 기동 오류입니다 — 토큰 카드로 조용히 물러나지 않습니다.
- 정적 앞문은 `/oauth/callback`을 콘솔 bundle로 응답하고(nginx vhost의 SPA 폴백이 이미 그렇습니다) `/api/`를 noa-server로 프록시해야 합니다. 바인딩 Cookie가 `Secure`를 가지려면 프록시의 `X-Forwarded-Proto: https`가 필요합니다.

## Content-Security-Policy

콘솔은 스켈레톤에 CSP 기준선을 `<meta http-equiv>`로 포함합니다(`packages/webui/index.html`, `src/csp.test.ts`가 고정):

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'
```

- 콘솔은 **동일 출처만** 사용하므로(자체 `/assets`, `/api`(REST와 WebSocket), favicon) 모든 지시문이 `'self'`입니다. 빌드에 인라인 script/style 블록이 없어 `script-src`는 엄격합니다.
- `style-src`는 스크립트에서 `style` 속성을 설정하는 세 개의 라벨 견본(`LabelCreateForm`, `LabelsView`, `MrLabels`)을 위해 `'unsafe-inline'`을 유지합니다; 정책에서 유일한 `unsafe-`입니다.
- `connect-src 'self'`는 동일 출처 WebSocket 다이얼을 포함합니다(CSP3는 `ws:`/`wss:`에 스킴 승격 후 self origin으로 일치).

**헤더 절반(배포 측).** meta 태그는 `frame-ancestors`를 실을 수 없고(`report-uri`/`sandbox`도 무시) 콘솔 앞의 리버스 프록시가 전체 헤더를 추가합니다——meta는 헤더를 빠뜨린 배포의 기준선으로 남습니다. daemon nginx vhost(정적 번들을 제공하는 `location /`):

```nginx
# 콘솔을 제공하는 server 블록 안, 정적 location에서만(/api/의 proxy_pass location은 서버 자신의 응답이라 CSP 불필요):
add_header Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'" always;
add_header X-Content-Type-Options "nosniff" always;
add_header Referrer-Policy "strict-origin-when-cross-origin" always;
```

`nginx -t && nginx -s reload`; 그 다음 브라우저에서 `https://noa.celestia.world/`: 로그인 카드가 스타일 적용되어 렌더링되고 DevTools에 "Refused to …"가 없으며, 로그인 후 대시보드에 착지(RPC WebSocket 업그레이드 성공——`connect-src` 통과), 문서는 프레임화되지 않습니다(`frame-ancestors`). 롤백: `add_header` 두 줄을 지우고 reload; meta 기준선은 번들에 남습니다.

## systemd 유닛

```ini
[Service]
EnvironmentFile=/etc/noa/noa-server.env
ExecStart=/usr/local/bin/noa-server --host 0.0.0.0 --port 3016
Restart=on-failure
```

- `0.0.0.0`으로 수신합니다(family-node 관례: 전체 라우트 베어러 인증 + 쓰기
  역할 강제, 안전한 노출 면);
- env 변경 후: `systemctl daemon-reload && systemctl restart`;
  `tr '\0' '\n' < /proc/$MAINPID/environ`에 새 키가 포함되는지 검증합니다;
- 프로덕션 인스턴스는 malkuth가 관리합니다(배포 경로를 만지기 전에 배포
  독점 클레임을 획득하세요).

## 포트와 도메인

포트 할당은 워크스페이스 장부(`_ledger/ports-and-domains.md`)에 있습니다;
프로덕션 인스턴스는 3016이며, 앞단 nginx가 TLS를 종료합니다.

## 다중 인스턴스

redb는 단일 파일 스토어입니다 — 인스턴스 하나, 데이터베이스 파일 하나.
다중 인스턴스 = 다중 디렉터리, 다중 포트(예: `chest-demo`와 프로덕션 chest의
듀얼 인스턴스 모드); 인스턴스 간 설정 전송은 RPC import / export로 하며,
설정 파일 복사로 하지 않습니다.

## 백업과 복원

서버 상태 전체 = redb 파일 + 스크래치 디렉터리 + env(자격 증명은 **의도적으로
제외됩니다** — 자격 증명의 복원은 재설정이지 복사가 아닙니다).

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

복원은 먼저 모든 산출물의 sha256을 검증합니다(절반쯤 손상된 백업은 아무 파일도
쓰지 않습니다); 기존 스크래치는 유지됩니다(앞서 있을 수 있으며 다음 웨이브가
대조합니다). **수용 게이트는 리허설입니다**: 내보내기 → 다른 머신에서 복원 → 구동 →
대조. 정기 내보내기에는 systemd timer를 권장합니다.

## 배포 후 검증

```bash
# Auth and readiness
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3016/api/v1/prs   # expect 401
# Mirror wave
curl -X POST -H "Authorization: Bearer $T" -H "Content-Type: application/json" \
  -d '{"job":"noa"}' http://127.0.0.1:3016/api/v1/mirror/run               # expect 202
```

미러 상세와 백플로우 시맨틱스:
[미러와 백플로우](../guide/mirror.md) 참조.