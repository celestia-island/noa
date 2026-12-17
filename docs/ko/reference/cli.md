# CLI 레퍼런스

`noa`는 워크스페이스 쪽 명령줄 진입점입니다(clap 파생; 실제 시그니처는
`noa --help`). 모든 명령은 `noa init`으로 초기화된 리포지토리 안에서
실행됩니다.

## 명령어 개요

| 명령어 | 용도 |
|---|---|
| `noa init` | 현재 디렉터리를 noa 리포지토리로 초기화 (`.noa` 메타데이터 디렉터리 생성) |
| `noa status` | 현재 워크스페이스 상태: head, 커밋되지 않은 변경, 워크스페이스 목록 |
| `noa log` | 현재 워크스페이스의 스냅샷 히스토리 (축약 렌더링 + 부모 체인 순회) |
| `noa snapshot` | 스냅샷 작업 (생성 / 검사) |
| `noa workspace` | 워크스페이스 관리: `workspace create <name>` (에이전트별 격리), 전환, 목록 |
| `noa remote` | 원격 관리 (add / set-url / list) |
| `noa push` / `noa pull` / `noa fetch` / `noa clone` | 원격과 동기화 (git 호환 시맨틱스) |
| `noa resolve <path>` | 중첩 경로를 트리 엔트리로 해석 |
| `noa coauthor` | 커밋에 공동 저자를 붙임 (에이전트 협업 귀속) |
| `noa hook` | 리포지토리 훅 관리 (센티널 표시와 함께 기존 훅을 안전하게 덮어씀) |
| `noa verify` | 현재 워크스페이스의 에이전트 로그에 `verify.run/1` 기록을 추가 (stdin 또는 `--file`로 JSON) — 검증 장부의 CLI 기록기 |
| `noa sync` | 동기화 작업 |
| `noa storage` | 스토리지 백엔드 작업 |
| `noa pr` | PR 라이프사이클 (포지 비의존): `pr create` / `pr list` / `pr diff` 등 |

## 워크스페이스 격리 워크플로

```bash
noa init
noa workspace create agent-a      # agent A's isolated workspace
# … edit inside the workspace …
noa snapshot -m "agent-a's changes"
noa log                           # sees only this workspace's parent chain
```

여러 에이전트가 각자 `workspace create`를 실행하며 서로의 head와 콘텐츠에는
보이지 않습니다 — 이것이 noa와 전통적 브랜치 워크플로의 근본적 차이입니다:
격리 단위는 ref가 아니라 워크스페이스입니다.

## 서버와의 협업

CLI의 push/pull/fetch/clone은 서버의 `/git/*` 스마트 프로토콜과 호환됩니다
(같은 git 호환 시맨틱스). 인증이 필요한 원격에 대해서는 `NOA_GIT_USER` +
`NOA_GIT_PASS` 환경 변수가 자격 증명을 주입합니다(clone/push/pull 모두에
주입; 토큰은 전송에만 쓰이며 **`.git/noa/config`에는 절대 기록되지
않습니다**). 원격이 noa-server를 가리키면:

```bash
noa remote add origin http://noa.example.com:3016/git/noa
noa push origin master
```

푸시는 receive-pack을 통과하며 인증된 신원이 필요합니다(토큰이 비밀번호를
겸하며, 역할에 쓰기 권한이 있어야 합니다). `noa push`가 게시하는 것은
**현재 워크스페이스 스냅샷**이라는 점에 유의하세요(클라이언트 쪽에서
`[noa export]` git 커밋으로 직렬화됩니다) — 편집한 뒤에는 먼저
`noa snapshot create`를 실행하고 푸시하세요; 스냅샷으로 만들지 않은 변경을
그대로 푸시하면 오래된 스냅샷이 게시됩니다.

## noa-server의 네이티브 원격

noa-server에 `origin = manual`로 등록된 저장소에는 git 미러가 없으므로 git 기반 `clone` / `pull` /
`push` 경로로는 접근할 수 없습니다. `--noa`로 추가한 원격은 대신 서버 자신의 읽기 API
(`/api/v1/refs`, `/snapshots`, `/tree/{hash}`, `/blob/{hash}`)를 사용합니다:

`libnoa::remote::pull_plan_from_server(root, server_base, token, repo, branch)`는 스냅샷 전체의 tree와
blob을 로컬 오브젝트 스토어로 가져와 메모리상의 `PullPlan`을 반환합니다(**스냅샷 내용 파일은 쓰지 않음**. `.noa/`를 초기화하고 `.gitignore`를 생성/갱신할 수 있음).
bearer는 호출자가 명시적으로 전달하며(여기서 환경에서 읽지 않고 저장하지도 않습니다).
```bash
noa remote add rsoc http://noa.example.com:3016/hed-rsoc-platform/master --noa
NOA_SERVER_TOKEN=<bearer> noa fetch -r rsoc   # 서버가 아는 모든 ref 나열
```

`fetch`와 `pull`은 bearer가 필요하며 `NOA_SERVER_TOKEN`(`NOA_API_TOKEN` 폴백)에서 읽습니다. `.noa/config`에는
결코 기록되지 않습니다.

- URL은 `<server base>/<repo>/<branch>`입니다. 첫 세그먼트가 저장소, 나머지가 브랜치입니다.
- `fetch`는 서버의 ref를 id를 줄여 나열합니다. 이름은 전체 일치로 비교하며, 제어 문자나 빈 `.`/`..`
  세그먼트, 128바이트 초과 ref는 **경고와 함께 건너뛰므로** 비정상 ref 하나가 목록 전체를 망가뜨리지
  않습니다.
- 데이터 계층은 `libnoa::remote::pull_plan_from_server`도 제공합니다. 스냅샷 전체의 tree와 blob을 로컬
  오브젝트 스토어로 가져와 메모리상의 `PullPlan`을 반환하며 **스냅샷 내용 파일은 전혀 쓰지 않습니다**(`.noa/`를 초기화하고 `.gitignore`를 생성/갱신할 수 있음).
- 작업량에는 상한이 있습니다: 트리 중첩 256단계, 활성 항목 2^20개, 계상된 확장량 256 MiB, 계획당
  blob 2^18개와 blob 바이트 8 GiB. 초과 시 즉시 실패합니다.
- 스냅샷 레코드의 `author` / `message` / `workspace` / `parents`에 bearer가 있으면 **거부**합니다
  (fail-closed).
- `noa fetch -r <remote>`는 서버의 ref를 나열하고, `noa pull -r <remote>`가 스냅샷을 워크스페이스로 물질화합니다(journal, 경로 안전, head 전진).

## verify와 장부

`noa verify`는 검증 장부(verification ledger)의 CLI 기록기입니다: 기록은
`verify.run/1` 스키마로 현재 워크스페이스의 에이전트 로그(JSONL, 추가
전용)에 추가됩니다. 기록은 `hardware=<hw-id>` 바인딩을 가질 수 있습니다
(워크스페이스 쪽 하드웨어 레지스트리 감사와 함께 작동).

> 권위 있는 장부는 파일 쪽(`/mnt/work/verify-ledger/`)에 있습니다; CLI
> 기록은 fail-open 이중 기록입니다 — 기록하는 쪽이 체인을 검증하지 않는
> 것은 설계 판단이며, 체인 검증은 읽는 쪽이 수행합니다.
