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

## noa-server에서 네이티브 pull

noa-server에 `origin = manual`로 등록된 저장소에는 git 미러가 없으므로 `clone` / `pull` /
`push`(모두 git 서브프로세스)로는 접근할 수 없습니다. `--noa`로 추가한 원격은 대신 서버 자신의
읽기 API(`/api/v1/refs`, `/snapshots`, `/tree/{hash}`, `/blob/{hash}`)를 사용합니다:

```bash
noa remote add rsoc http://noa.example.com:3016/hed-rsoc-platform/master --noa
NOA_SERVER_TOKEN=<bearer> noa pull -r rsoc
NOA_SERVER_TOKEN=<bearer> noa fetch -r rsoc   # 서버가 아는 모든 ref 나열
```

- URL은 `<server base>/<repo>/<branch>`입니다. 첫 경로 세그먼트가 저장소이고 나머지가 브랜치입니다
  (브랜치에는 `/`가 들어갈 수 있습니다).
- `pull`은 ref `<repo>/<branch>`를 선택하고 없으면 `mirror/<repo>/<branch>`로 폴백합니다. 전역
  스냅샷 목록을 페이지 단위로 훑어 해당 스냅샷을 찾고, 모든 tree와 blob을 로컬 오브젝트 스토어로
  가져와(해시 검증) 파일을 워크스페이스에 쓰고, `HEAD` ref와 `default` 워크스페이스 head를 그
  스냅샷으로 진행시킵니다.
- bearer 토큰은 `NOA_SERVER_TOKEN`(`NOA_API_TOKEN` 폴백)에서 읽으며 `.noa/config`에 결코 기록되지
  않습니다.
- 스냅샷에 있는 파일만 씁니다. 디스크에 이미 있고 스냅샷에 없는 파일은 그대로 둡니다(이는
  materialize이며 클린 checkout이 아닙니다). 경로 위의 심볼릭 링크는 절대 따라가거나 삭제하지 않고
  충돌하는 엔트리를 거부합니다.
- 거부된 pull은 **워크스페이스 파일을 전혀 쓰지 않습니다**: 모든 경로는 첫 쓰기 전에 검증되고(워크스페이스
  밖, 임의 깊이의 `.noa/` 또는 `.git/` 안, `.`/`..` 구성요소를 가진 트리 엔트리는 거부됨) 중간에
  실패하면 pull이 손댄 것을 모두 되돌립니다. 다만 `.noa/`를 초기화하고 가져온 객체를 저장했을 수는
  있습니다.
- `noa_empty` 센티널을 가리키는 ref는 스냅샷 스캔을 건너뛰고 아무것도 materialize하지 않으며,
  두 head 모두 센티널이 됩니다.
- 이 경로에서는 `push`를 사용할 수 없습니다. 미러 저장소는 git 원격으로 계속 동작합니다.

- ref 이름은 전체 일치로 비교합니다. 제어 문자나 빈 `.`/`..` 세그먼트를 가진 비정상 ref는 경고와 함께
  건너뛰어 목록 전체를 망가뜨리지 않습니다. 실제로 선택된 ref는 엄격하게 검증합니다.
- 작업량에는 상한이 있습니다: 트리 중첩 256단계, 동시 보유 항목 2^20개, 계상된 확장량 256 MiB
  (항목 바이트 + 미처리 노드가 보유한 조상 체인), pull당 blob 2^18개와 blob 바이트 8 GiB. 초과 시
  메모리를 소진하지 않고 즉시 실패합니다.
- 덮어쓸 파일은 pull 동안 `.noa/pull-tmp/`로 **이동**되고 성공 시 삭제됩니다. 실패하면 이름을 되돌립니다.
  중단 잔여물은 다음 pull 시작 시 청소되므로 이 디렉터리는 보통 비어 있습니다.
- 스냅샷 레코드의 author / message / workspace / parents에 bearer가 있으면 거부합니다(그렇지 않으면
  로컬에 저장되어 `noa log`가 출력하게 됨).

## verify와 장부

`noa verify`는 검증 장부(verification ledger)의 CLI 기록기입니다: 기록은
`verify.run/1` 스키마로 현재 워크스페이스의 에이전트 로그(JSONL, 추가
전용)에 추가됩니다. 기록은 `hardware=<hw-id>` 바인딩을 가질 수 있습니다
(워크스페이스 쪽 하드웨어 레지스트리 감사와 함께 작동).

> 권위 있는 장부는 파일 쪽(`/mnt/work/verify-ledger/`)에 있습니다; CLI
> 기록은 fail-open 이중 기록입니다 — 기록하는 쪽이 체인을 검증하지 않는
> 것은 설계 판단이며, 체인 검증은 읽는 쪽이 수행합니다.
