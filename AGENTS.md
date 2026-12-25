# tokendex

claude · codex · agy의 로컬 로그를 읽어 **토큰 사용량과 남은 사용량을 실시간으로 집계**하는 Rust 터미널 대시보드.
`tokendex`로 실행하면 전체 화면에 떠서 2초마다 갱신된다.

## 명령

| 할 일 | 명령 |
|---|---|
| 빌드 | `cargo build --release` (경고 0개 유지) |
| 테스트 | `cargo test --release` |
| 실데이터 성능 | `cargo test --release -- --ignored --nocapture` |
| 화면 확인 | `COLUMNS=120 LINES=40 ./target/release/tokendex --once` |
| JSON | `./target/release/tokendex --json` |

- 에이전트는 실시간 TUI를 띄우지 않는다(종료할 수 없다). 화면은 `--once`와 렌더 테스트로 확인한다.
- `~/.local/bin/tokendex`는 `target/release/tokendex`로 가는 링크다. 릴리스 빌드가 곧 배포다.

## 구조

| 파일 | 역할 |
|---|---|
| `src/sources/{claude,codex,agy}.rs` | 도구별 로그 파서 |
| `src/sources/pb.rs` | 스키마 없는 protobuf 읽기 (agy) |
| `src/sources/quota.rs` | 남은 양 조회 공유: 프로그램 찾기, 캐시, 잠금 (agy·codex) |
| `src/scan.rs` | 증분 스캐너: 파일 크기·mtime·inode를 기억하고 이어 쓴 줄만 읽는다 |
| `src/pricing.rs` | 모델·UTC 적용일·프롬프트 구간별 API 정가와 이벤트 비용 환산 |
| `src/stats.rs` | 집계 (기간별 합계, 5시간 창, 분당 토큰, 세션, 모델) |
| `src/tui/` | ratatui 화면. `theme.rs`는 색, `draw.rs`는 배치 |
| `src/fmt.rs` | 숫자·시간 표기 |

## 데이터 출처 (검증됨, 바꿀 때는 실데이터로 다시 검증)

- **Claude 사용량**: `~/.claude/projects/**/*.jsonl`의 assistant 줄 `message.usage`. 스트리밍과 이어하기 때문에 같은 메시지가 여러 줄·여러 파일에 나온다 → `message.id + requestId`로 중복 제거.
- **Claude 남은 양**: `~/.claude/usage.json` (`five_hour`/`seven_day`의 `used_percentage`, `resets_at`). 사용자의 statusline 스크립트(`~/.claude/statusline.sh`)가 Claude Code의 `rate_limits`를 받아 기록한다.
- **Codex 사용량**: `~/.codex/sessions/**/rollout-*.jsonl`과 압축된 `*.jsonl.zst`(같은 폴더에 있음). `token_count` 이벤트의 세션 누적 `total_token_usage`를 **차이로** 계산한다. `last_token_usage` 합은 약 3% 적게 나온다. `input_tokens`에 캐시가 포함되어 있다.
- **Codex 남은 양**: 두 곳 가운데 더 새로운 것을 쓴다.
  - 로그: 같은 이벤트의 `rate_limits.primary`(5시간)·`secondary`(주간). 이 컴퓨터에서 codex를 마지막으로 쓴 때의 값이다.
  - 조회: `codex app-server`에 줄 단위 JSON으로 `initialize` → `initialized` → `account/rateLimits/read`를 보낸다. 대화를 시작하지 않으며 약 0.7초 걸린다. 60초마다 조회하고, 실패하면 로그의 값을 본 때와 함께 그대로 둔다.
- **agy 사용량**: `~/.gemini/antigravity{-cli,}/conversations/*.db`의 `gen_metadata.data` protobuf 필드 1→17→2 (2=입력, 3=출력(=9+10), 5=캐시 읽기). 시각은 `last_step_index`가 가리키는 `steps.metadata` 필드 1의 Timestamp.
- **agy 프로젝트**: `conversation_summaries.db`의 `workspace_uris`.
- **agy 남은 양**: 로컬 파일에는 없다. `agy -p "/usage" --output-format json`이 턴·토큰을 쓰지 않고(새 대화도 안 생김) `command.data.groups[].buckets[]`의 `remaining_fraction`, `reset_time`을 돌려준다(약 7초). `gemini-5h`/`gemini-weekly`가 agy 본 한도이고, `3p-*`는 agy 안에서 쓰는 Claude/GPT 한도다. 60초마다 조회한다.
- **찾기와 조회 공유**: `agy`와 `codex`는 `PATH`에서 먼저 찾고, 없으면 `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin`에서 찾는다(Ghostty 셸 PATH에 homebrew가 없어 조회가 실패한 적이 있다). 조회 결과(원문)는 `dirs::cache_dir()/tokendex/`의 `agy-quota.json`·`codex-quota.json`에 두고 55초 안이면 모든 인스턴스가 재사용한다. 조회는 `agy-quota.lock`·`codex-quota.lock`(OS 파일 잠금, 프로세스 종료 시 자동 해제)으로 한 인스턴스만 한다. `r`은 그 순간 이후에 쓰인 결과만 받는다.

- **API 정가 환산** (2026-11-30 확인): claude가 확정한 USD/100만 토큰 가격표를 `src/pricing.rs` 상수로 사용한다. 실제 구독 청구액이 아닌 API 정가 환산값이며, 가격 없는 모델의 토큰은 `unpriced_tokens`로 따로 세어 JSON에 남긴다. 모델별 UTC 적용일과 이벤트 프롬프트 크기 경계를 적용하고 Claude 캐시 쓰기 5분/1시간 TTL 및 fast 2배를 반영한다.
- **가격 출처** (2026-11-30 확인): Anthropic <https://platform.claude.com/docs/en/about-claude/pricing>, OpenAI <https://developers.openai.com/api/docs/pricing>, Google <https://ai.google.dev/gemini-api/docs/pricing> 및 Gemini Hydrogen의 Vertex Global <https://cloud.google.com/vertex-ai/generative-ai/pricing>. `status=third-party`는 `gpt-5.4-mini`(<https://benchlm.ai>)와 `gpt-5.3-codex`(<https://litellm.ai>), `status=estimated`는 `gemini-4-argon-c`(Argon 단가), `gemini-3.8-flash-n`·`gemini-3.7-flash-control`(Flash 단가)이다. `codex-auto-review`·`unknown`과 표에 없는 모델은 가격 없음으로 둔다. 2026-12-25에 Anthropic·OpenAI·Google 공식 표를 다시 확인해 `claude-opus-5-6`, `claude-sonnet-5-6`, `gpt-6.3-astra`를 넣었다. `gpt-5.6-sol`은 공식 가격이 바뀌었는데 바뀐 날을 몰라 확인한 날(2026-12-25)부터 적용한다. Argon·Carbon·Argon C는 2026-12-01, Flash·Flash N·Flash Control은 2027-01-01에 프로모션 종료 단가를 적용한다.
- **원화 환율** (2026-11-30 확인): 기본 `1335.4 KRW/USD`는 하나은행 2026-11-27 최종 고시 매매기준율(<https://www.kebhana.com/cont/mall/mall15/mall1501/index.jsp>)이다. `--krw-rate`가 `TOKENDEX_USD_KRW`보다 우선하며 허용 범위는 100~10000이다. 데모 기본값도 동일하다.

## 규칙

- agy를 실행할 때(`/usage`)는 반드시 `--log-file`을 임시 폴더로 준다.
- **agy 폴더에 아무것도 쓰지 않는다.** SQLite는 `immutable=1` URI로 열고, WAL이 비어 있지 않을 때만 임시 폴더의 복사본을 연다. 일반 읽기 전용으로 열어도 `-shm`/`-wal`이 생긴다.
- codex를 실행할 때는 `app-server --disable plugins`로 한도만 묻고 대화를 시작하지 않는다. `--disable plugins`를 빼면 띄울 때마다 등록된 플러그인 저장소에 `git ls-remote`를 보낸다.
- 인증 파일(`oauth_creds.json`, `auth.json`, `.credentials.json` 등)은 읽지 않는다.
- 색은 `src/tui/theme.rs`의 검증된 팔레트만 쓴다(Claude 주황, Codex 파랑, agy 청록. 색각 이상 검사 통과). 도구 색은 마커·막대·선에만 쓰고, 글자는 중립색으로 쓴다. 상태 색(경고·위험)은 아이콘과 글자를 함께 쓴다.
- 화면은 60~220칸 어디서도 넘치거나 패닉하지 않아야 한다. 렌더 테스트가 여러 크기를 검사한다.
- 집계 방식을 바꾸면 Python 등으로 독립 계산해서 숫자를 대조한다.

## 스크린샷 증거 (필수)

에이전트끼리 화면을 두고 상의할 수 있도록, **화면에 영향을 주는 변경은 항상 스크린샷으로 증거를 남긴다.**

- 실데이터 증거: `scripts/shot.sh <label>` → `.shots/<label>-80x30.{svg,png}`, `.shots/<label>-140x45.{svg,png}`. `.shots/`는 gitignore되며 커밋하지 않는다.
- README용 공개 이미지: `scripts/shot.sh --demo <label>` → `docs/images/dashboard-140x45.png`, `docs/images/dashboard-80x30.png`, `docs/images/sessions-140x45.png`. 실제 파일과 agy·codex 명령을 사용하지 않는 `--demo` 데이터만 허용한다. SVG는 임시 폴더에 만들고 PNG만 저장소에 남긴다. PNG 변환이 막힌 환경(codex 샌드박스 등)에서는 보존된 임시 SVG 경로를 보고하여 claude가 변환한다.
- 워커의 `.runs/<역할>.out.md`, claude의 보고, 작업 기록에 스크린샷 경로를 적는다. 바꾸기 전과 후를 비교할 때는 label에 `before-`/`after-`를 붙인다.
- 검토하는 쪽은 숫자·텍스트만 보지 말고 스크린샷을 열어 확인한다(claude는 Read로 PNG를 본다).
- `docs/images/`의 데모 PNG는 커밋한다. 공개 저장소와 README에는 실데이터(프로젝트·모델 이름, 토큰 수)가 들어간 스크린샷을 절대 넣지 않는다.

## 작업 방식

- 공통 워크플로(`~/.claude/skills/workflow`)를 따른다: `orch quota` 단계에 따라 조사는 agy, 실행·검토는 codex에게 넘긴다.
- **형상관리(커밋, 히스토리, push, GitHub)는 모두 codex가 한다.** claude는 git을 직접 하지 않는다.
  - codex 샌드박스는 작업 폴더의 `.git` 쓰기와 네트워크를 막는다. git 워커는 `--add-dir <저장소>/.git -c sandbox_workspace_write.network_access=true`가 있어야 커밋·push할 수 있다(2026-11-29 실측). orch에 이 설정을 넣는 일은 사용자 결정을 기다린다.
- 커밋 메시지는 `feat:` / `fix:` / `docs:` 접두사를 쓰고 영어로 쓴다. **`Co-Authored-By` 같은 AI 기여자 표기를 넣지 않는다.**
- README에는 프로젝트 설명만 넣는다(개발·라이선스·번역 절 없음).
- **코드에 주석을 쓰지 않는다**(개인 프로젝트, 토큰 절약). 의도는 이름과 테스트로 드러낸다. 셸 스크립트도 같다.
- **작업 기록은 이 파일의 「작업 기록」에 최신순으로 남긴다.** 날짜, 한 일, 결정, 남은 문제를 적는다.

## 작업 기록

### 2026-12-25 codex 남은 양을 도구에서 직접 읽기
- 사용자 보고: codex의 남은 양이 tokendex에 온전히 갱신되지 않는다.
- 원인: codex 남은 양을 세션 로그에서만 읽었다. 이 컴퓨터에서 codex를 쓰지 않는 동안에는 마지막으로 쓴 때의 값이 그대로 남고, 다른 곳에서 쓴 양은 보이지 않는다. agy는 직접 조회하므로 맞았다.
- 수정: `codex app-server`에 60초마다 직접 묻고, 로그와 조회 가운데 더 새로운 값을 쓴다. agy가 쓰던 찾기·캐시·잠금을 `src/sources/quota.rs`로 옮겨 함께 쓴다. 끄는 선택은 `--no-codex-quota`(`TOKENDEX_NO_CODEX_QUOTA=1`)다. `--once`·`--json`은 로그 읽기와 두 조회를 동시에 한다.
- 결정: 플러그인 기능을 끄고 띄운다(끄지 않으면 매번 플러그인 저장소에 접속한다). 조회에 실패하면 따로 알리지 않고 카드 아래 "as of … ago"로 값의 나이를 보여 준다.
- 함께 고침: 다른 곳에서만 쓴 창은 이 컴퓨터의 토큰 기록이 0이라 남은 토큰이 "≈ 0"으로 나왔다. 이제 추정하지 않는다. 일부만 다른 곳에서 썼으면 추정이 실제보다 적게 나온다.
- 가격표: 새 모델 세 개가 빠져 금액이 실제보다 훨씬 작게 나왔다. 공식 표에서 확인해 넣고, 표에 있는 Anthropic·OpenAI 모델 30개를 스크립트로 공식 표와 대조했다(다름 0).
- 검증: 릴리스 빌드 경고 0개, 테스트 92개 통과·1개 무시, clippy 신규 0. 별도 Python 조회와 5시간·주간 값과 리셋 시각이 일치한다. 조회 한 번에 약 0.7초·CPU 0.1초이고 딸린 프로세스가 없다. 화면은 `.shots/before-codex-live-{80x30,140x45}.png`, `.shots/after-codex-live-{80x30,140x45}.png`.
- 남은 문제: 이미 떠 있는 tokendex는 다시 켜야 반영된다. `gemini-4-hydrogen-tiered-high`는 공식 표에서 찾지 못해 가격 없음으로 둔다. 군더더기 점검은 아직 하지 않았다. codex를 쓸 수 없는 동안이라 사용자 허락을 받아 claude가 커밋하고 push했다.

### 2026-12-04 agy 남은 양 표시 복구와 조회 공유
- 사용자 보고: tokendex에 agy 남은 양이 뜨지 않고, `work`로 연 탭은 `tokendex --no-agy-quota`로 켜진다.
- 원인 1: Ghostty 셸의 PATH에 `/opt/homebrew/bin`이 없어 `Command::new("agy")`가 실패했다(agy는 `/opt/homebrew/bin/agy`). 그 PATH로 실행해 `agy /usage failed`를 재현했다.
- 원인 2: agent-synapse의 `scripts/work`가 이미 켜진 tokendex가 있으면 중복 조회를 피하려고 `--no-agy-quota`를 붙였다.
- 수정: `src/sources/agy.rs`에 agy 위치 찾기(PATH → 알려진 설치 위치)와 인스턴스 간 공유 캐시·잠금을 넣었다. `r`(재스캔)은 강제 조회로 그 뒤에 쓰인 결과만 받는다. `scripts/work`의 분기는 agent-synapse에서 지웠다.
- 검증: 릴리스 빌드 경고 0개, 테스트 84개 통과(실데이터 성능 1개 무시). 사용자 셸 PATH로 `--once` 정상 표시(첫 실행 5.3초, 캐시 재사용 0.4초), 동시에 3개 실행 시 agy 1회 실행, `--json`의 `quota_status`가 `ready`.
- codex 검토: 낡은 잠금 삭제 경쟁을 OS 파일 잠금으로 제거하고 잠금 열기 실패 시 직접 조회·상대 PATH 절대경로화를 보완했다. 경고 오류화 릴리스 테스트 86개 통과·1개 무시, 릴리스 빌드 경고 0개, clippy 기존 경고 5종(신규 0), diff 검사·무주석 확인 통과. `.shots/after-agy-path-{80x30,140x45}.png`를 직접 확인했으며 판단 필요 항목은 없다.
- 남은 문제: 이미 떠 있는 tokendex 프로세스는 옛 바이너리다. 다시 켜야 반영된다.

### 2026-11-30 원화 환산 형상관리
- 소스·테스트, README·공개 데모 PNG, 작업 기록을 성격별 커밋으로 나눠 origin main에 일반 push한다.
- 공개 점검에서 작업 기록의 실제 금액 예시와 과거 실데이터 토큰 합계를 제거했다. 데모 이미지 3장을 직접 확인했으며 `.shots/`·`.runs/`와 backup 브랜치는 공개 대상에서 제외한다.
- 형상관리 결과와 원격 HEAD 대조는 `.runs/git.out.md`에 남긴다.

### 2026-11-30 API 정가 원화 환산
- 사용자 지시: 정가 환산 가격을 세 도구의 모든 모델을 합쳐 원화로 보여 준다. 이어서 "전체 가격 하나만 `₩ 1,335.4` 형태로 보여 주고 나머지는 없애라."
- 분담: agy가 OpenAI·Google 정가와 환율을 조사했고, claude가 Anthropic 가격과 주요 값을 확인해 가격표를 확정했다. codex가 `src/pricing.rs`(모델·적용일·프롬프트 구간별 단가, Claude 1시간 캐시 쓰기, fast 2배), 기간·도구·모델·세션 비용 집계, JSON `pricing`/`totals`, `--krw-rate`·`TOKENDEX_USD_KRW`를 구현했다. agy가 README를 고쳤다.
- 화면: 헤더 큰 숫자 옆에 오늘 전체 합계 하나(`₩ 1,335.4` 형식)만 보인다. 카드·Top models·Sessions·7d/30d 금액은 사용자 지시로 뺐다. 가격 없는 모델의 토큰은 JSON `unpriced_tokens`에만 남는다.
- 검증: 릴리스 빌드 경고 0개, 테스트 78개 통과(실데이터 성능 1개 무시). 독립 Python 계산과 오늘·7일의 토큰·USD 비용·가격 없는 토큰이 세 도구 모두 일치했다.
- 스크린샷: 실데이터 `.shots/after-trim-{80x30,140x45}.png`, 공개 데모 `docs/images/{dashboard-140x45,dashboard-80x30,sessions-140x45}.png`(샌드박스 밖에서 변환).
- 남은 문제: 기본 환율은 고정값이라 시간이 지나면 `--krw-rate`로 바꿔야 한다. Xcode 라이선스 미동의 상태라 `cc`·`git`이 막히는 셸이 있다. `DEVELOPER_DIR=/Library/Developer/CommandLineTools`를 주면 동작한다.

### 2026-11-29 형상관리 정리
- README 축약, Rust·셸 주석 제거, `rebuild_at(now)` 기반 불안정 테스트 수정, 규칙·작업 기록을 성격별 커밋으로 나눴다.
- 결정: `main`의 모든 커밋에서 `Co-Authored-By:` 줄만 제거하고 작성자·날짜·파일 내용·병합 구조가 보존됐음을 18개 커밋 모두에서 대조했다. 작업 기록의 옛 해시는 커밋 제목으로 대응시켜 갱신했고 `backup/real-screenshots`는 변경하거나 push하지 않는다.
- 검증: 릴리스 빌드 경고 0개, 릴리스 테스트 68개 통과·실데이터 성능 1개 무시. 화면 동작 변경이 없어 스크린샷 재생성은 불필요하다.
- 공개: `origin main`만 `--force-with-lease`로 갱신하며, 실행 결과·기여자 표기 수·원격 해시 대조는 `.runs/git.out.md`에 기록한다. 남은 구현 문제 없음.

### 2026-11-29 flaky 테스트 안정화
- 원인: 렌더 테스트 fixture와 `App::rebuild`가 현재 시각을 따로 읽었다. fixture의 -1초 보정까지 겹쳐 남은 4200초가 4199초가 되고, 분 단위 버림으로 기대한 `1h10m`이 `1h09m`으로 바뀌었다. 전체 실행에서 대상 테스트와 같은 fixture를 쓰는 대시보드 테스트의 실패를 재현했다.
- 수정: `src/tui/mod.rs`에 `rebuild_at(now)`를 분리하고 `src/tui/draw.rs`의 fixture와 재집계를 고정 시각으로 통일했다. 분·시·자정 경계에서 1초 진행과 시각 원복을 검증하는 회귀 테스트를 추가했다.
- 검증: 릴리스 빌드 경고 0개, 렌더 테스트 14개 통과, 기본 병렬 전체 릴리스 테스트 5회 연속 각각 68개 통과·실데이터 성능 1개 무시. 변경한 두 Rust 파일의 rustfmt 검사 통과. 결과는 `.runs/flaky.out.md`, 실행 로그는 `.runs/flaky-build.log`, `.runs/flaky-test-1.log`부터 `.runs/flaky-test-5.log`에 남겼다.
- 결정: 실제 집계식과 화면 동작은 유지하고 테스트의 시계만 고정했다. 화면 변경이 없어 스크린샷 재생성은 불필요하다. git·커밋·실시간 TUI는 사용하지 않았다. 남은 문제 없음.

### 2026-11-28 공개 레포 게시
- 사용자 지시: GitHub `Damorisu/tokendex`(공개)에서 작업하고, 가짜 데이터 스크린샷과 다이어그램을 넣은 README를 올린다. Gemini(agy)를 적극적으로 쓴다.
- 공개 전 정리: 실데이터 스크린샷 커밋 2개를 `main` 히스토리에서 뺐다(`git filter-branch`). 원본은 로컬 `backup/real-screenshots`에만 있고 push하지 않는다. 원격의 첫 커밋은 `--allow-unrelated-histories`로 합쳤다.
- 분담: codex는 `--demo`(결정적 가짜 데이터)와 `--view`, `shot.sh --demo`를 구현했다. agy는 README를 썼다(Mermaid 3개). codex가 첨부 이미지로 검증했다(개인정보·배치·색·Mermaid 통과, README 사실 수정).
- 스크린샷: `docs/images/dashboard-140x45.png`, `dashboard-80x30.png`, `sessions-140x45.png`(모두 `--demo`).
- orch 버그 수정(공통 `bin/orch`, 미커밋): codex의 `-i <FILE>...`가 뒤의 지시문까지 이미지로 먹어 "No prompt provided"로 실패했다. 지시문 앞에 `--`를 넣었다.
- codex는 이번에도 `.git/index.lock` 권한 때문에 커밋하지 못했다. claude가 커밋하고 push했다.
- 남은 판단: 패널 제목의 대비가 낮다(codex 지적).

### 2026-11-28
- **공개 전 README·데모 검증 (verify)**: `docs/images/dashboard-140x45.png`, `docs/images/dashboard-80x30.png`, `docs/images/sessions-140x45.png`를 직접 열어 데모 프로젝트 5종만 표시되며 잘림·겹침·빈 패널·도구 색 혼동이 없음을 확인했다. 이미지 메타데이터와 README에서도 지정된 실제 프로젝트명·사용자명·홈 경로·이메일은 발견되지 않았다. README의 Rust 최소 버전을 현재 의존성이 요구하는 1.89+로 고치고, `--view`의 초기 live 화면 적용, 압축 로그 재파싱, 스캔 간격·통계 재계산·화면 갱신 주기를 코드에 맞췄다. Mermaid 3개는 육안 문법 검사를 통과했다(실제 GitHub 렌더·원격 설치는 미실행). 릴리스 빌드 경고 0개, 테스트 67개 통과·실데이터 성능 1개 무시, 데모 JSON·양쪽 단발 화면·CLI 예제·경로·diff 검사를 통과했다. README만 고쳐 이미지 재생성은 불필요하며 `src/demo.rs`와 PNG는 유지했다. 남은 판단 사항은 패널 제목·카드 도구명의 낮은 대비(약 1.89:1)이며 수정하지 않았다. 결과는 `.runs/verify.out.md`에 남겼고 커밋·push는 하지 않았다.
- **공개 README 데모 모드 (demo)**: `--demo`가 스캐너·agy 조회에 진입하지 않고 고정 시드로 21일치 합성 데이터, 지정된 공개용 프로젝트·모델과 한도, live 세션 2개를 만들며 실행 중 사용량을 늘리도록 구현했다. `--view dashboard|sessions`를 추가하고, `shot.sh`의 실데이터 증거는 gitignore된 `.shots/`, 데모 PNG 3종만 `docs/images/`에 저장하도록 분리했다. agy 테스트 프로젝트 이름은 `my-app`으로 바꿨다. 릴리스 빌드 경고 0개·테스트 67개 통과(실데이터 성능 1개 무시), 데모 CLI의 JSON·단발 화면·SVG·agy 미호출 및 스크립트 저장 경로를 확인했다. `scripts/shot.sh --demo readme-check`의 PNG 변환은 샌드박스에서 실패했다. 원본 SVG는 `<임시 폴더>/dashboard-140x45.svg`, 같은 폴더의 `dashboard-80x30.svg`, `sessions-140x45.svg`에 보존했다. 세 화면을 임시 PNG로 열어 배치·그래프·한도를 확인했지만 대체 변환기의 일부 기호 손상으로 최종 증거에 쓰지 않는다. 요청한 커밋은 샌드박스가 `.git/index.lock` 생성을 차단하여 미커밋으로 남겼다. 남은 일은 claude의 원본 SVG→PNG 변환·커밋이며 판단이 필요한 구현 사항은 없다. README는 수정하지 않았다.
- **화면 polish (미커밋, 기준 `9233323`)**
  - 큰 숫자 M을 가운데 꼭짓점이 보이는 5칸 글꼴로 수정하고, M·K·B의 모양과 숫자와의 구별을 회귀 테스트로 고정했다.
  - 최근 60분 그래프를 1분=1칸의 도구별 누적 막대로 교체했다. 일별 차트와 1/8 블록·fg/bg 렌더링을 공유하며, 좁은 화면은 최근 분만 표시하고 축도 보이는 범위에 맞춘다.
  - SVG 블록의 같은 색·높이·불투명도 사각형을 가로로 병합해 세로 이음새를 없앴다. 기존 배경 병합도 유지한다.
  - 검증: 릴리스 빌드 경고 0개, 릴리스 테스트 61개 통과·1개 무시, 120×40 `--once`, SVG 독립 XML 검사(인접 병합 누락·범위 초과·Braille 점 없음). 기존 PNG와 임시 PNG 렌더로 M·막대·이음새를 확인했다.
  - 스크린샷: `docs/screenshots/after-polish-80x30.svg`, `docs/screenshots/after-polish-140x45.svg`. `scripts/shot.sh after-polish`의 PNG 변환은 실패해 SVG를 남겼다. 임시 PNG는 마커 글자 변환에 한계가 있어 최종 증거로 쓰지 않는다.
  - 남은 문제: PNG는 샌드박스 밖에서 변환해야 한다. 판단이 필요한 구현 사항은 없다.
  - claude 확인: 샌드박스 밖에서 `scripts/shot.sh after-polish`로 PNG를 다시 만들었다(`docs/screenshots/after-polish-*.png`, agy 한도 정상 표시). M 판독, 60분 누적 막대, 줄무늬 제거를 눈으로 확인했다. before는 `docs/screenshots/dashboard-*.png`.
- **v0.3 대시보드** (`a0e8c49`)
  - 사용자 피드백: "htop을 너무 모방했다. 전체 집계와 도구별 남은 사용량을 실시간으로, 그래프로 꾸며라."
  - 화면: 오늘 합계를 큰 블록 숫자로, 60분 실시간 선 그래프, 도구 카드(남은 5h·주간 %, 남은 토큰 추정, 소진 ETA, 실시간 소모율), 아래 2×2(일별 누적·오늘 토큰 구성·시간대 히트맵·상위 모델). 세션 표는 Tab 뒤로 옮겼다.
  - 분담: claude가 명세와 검증, codex가 구현(테스트 38개, Python 독립 대조), agy가 agy 할당량 출처 조사.
  - 남은 토큰 추정 = 공식 창 안 토큰 ÷ 사용% × 남은%. ETA는 5분 평균 소모율 기준이다.
- **agy 남은 양 연결** (`fd0082c`)
  - agy 조사로 `/usage` 명령을 찾았고, claude가 턴·토큰 0과 새 대화가 없음을 확인했다. 60초마다 백그라운드에서 조회한다.
  - codex 구현에서 빠진 점을 claude가 고쳤다: `--log-file`을 주지 않으면 실행할 때마다 agy `log/`에 새 파일(약 11KB)이 생긴다. 이제 임시 폴더에 쓰고 지운다(실측 45→45개).
  - 카드의 `now`를 ETA와 같은 5분 평균으로 바꿨다. 헤더에 "가장 먼저 바닥나는 한도"를 넣었다.
- **v0.2 htop형 TUI** (`cf4f964`, 검토 수정 `24734a8`)
  - 증분 스캐너를 도입해 재스캔이 약 4ms로 줄었다.
  - codex 검토에서 로그 교체 감지, 정렬 동률 고정을 고쳤다.
- **v0.1 한 번 출력하고 끝나는 CLI** (`2b6ab4e`, 검토 수정 `cad408e`)
  - 요구사항을 잘못 이해했다. 사용자는 계속 떠 있는 실시간 화면을 원했다.
- **결정**
  - Claude 남은 양은 statusline이 남기는 `usage.json`에서 읽는다.
  - Codex 집계는 누적 차이 방식으로 한다(Python 독립 계산과 일치).
  - agy 남은 양은 `agy /usage`로 읽는다.
- **v0.1이 만든 agy `-shm`/빈 `-wal` 225쌍**: 사용자가 삭제를 허락했지만, 확인해 보니 이미 없었다. agy가 DB를 열었다 닫을 때 SQLite가 스스로 정리한 것으로 보인다. `antigravity-ide/`의 4쌍은 IDE가 만든 것(08/30, 11/23)이라 두었다.
- **스크린샷 증거 도입 (진행 중)**: 사용자 지시("에이전트끼리 잘 상의할 수 있도록 항상 스크린샷으로 증거를 남겨라"). codex가 `--screenshot`과 `scripts/shot.sh`를 만들고 있다. 같은 작업에서 빠져 있던 agy 출처 `~/.gemini/antigravity-ide/conversations`를 추가한다(같은 대화 ID 중복 제거).
- **남은 문제**
  - `orch close`는 `.runs/`를 통째로 지운다. 다음 워커의 입력 파일은 close 뒤에 써야 한다.
