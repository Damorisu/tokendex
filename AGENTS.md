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
| `src/scan.rs` | 증분 스캐너: 파일 크기·mtime·inode를 기억하고 이어 쓴 줄만 읽는다 |
| `src/stats.rs` | 집계 (기간별 합계, 5시간 창, 분당 토큰, 세션, 모델) |
| `src/tui/` | ratatui 화면. `theme.rs`는 색, `draw.rs`는 배치 |
| `src/fmt.rs` | 숫자·시간 표기 |

## 데이터 출처 (검증됨, 바꿀 때는 실데이터로 다시 검증)

- **Claude 사용량**: `~/.claude/projects/**/*.jsonl`의 assistant 줄 `message.usage`. 스트리밍과 이어하기 때문에 같은 메시지가 여러 줄·여러 파일에 나온다 → `message.id + requestId`로 중복 제거.
- **Claude 남은 양**: `~/.claude/usage.json` (`five_hour`/`seven_day`의 `used_percentage`, `resets_at`). 사용자의 statusline 스크립트(`~/.claude/statusline.sh`)가 Claude Code의 `rate_limits`를 받아 기록한다.
- **Codex 사용량**: `~/.codex/sessions/**/rollout-*.jsonl`과 압축된 `*.jsonl.zst`(같은 폴더에 있음). `token_count` 이벤트의 세션 누적 `total_token_usage`를 **차이로** 계산한다. `last_token_usage` 합은 약 3% 적게 나온다. `input_tokens`에 캐시가 포함되어 있다.
- **Codex 남은 양**: 같은 이벤트의 `rate_limits.primary`(5시간)·`secondary`(주간).
- **agy 사용량**: `~/.gemini/antigravity{-cli,}/conversations/*.db`의 `gen_metadata.data` protobuf 필드 1→17→2 (2=입력, 3=출력(=9+10), 5=캐시 읽기). 시각은 `last_step_index`가 가리키는 `steps.metadata` 필드 1의 Timestamp.
- **agy 프로젝트**: `conversation_summaries.db`의 `workspace_uris`.
- **agy 남은 양**: 로컬 파일에는 없다. `agy -p "/usage" --output-format json`이 턴·토큰을 쓰지 않고(새 대화도 안 생김) `command.data.groups[].buckets[]`의 `remaining_fraction`, `reset_time`을 돌려준다(약 7초). `gemini-5h`/`gemini-weekly`가 agy 본 한도이고, `3p-*`는 agy 안에서 쓰는 Claude/GPT 한도다. 60초마다 조회한다.

## 규칙

- agy를 실행할 때(`/usage`)는 반드시 `--log-file`을 임시 폴더로 준다.
- **agy 폴더에 아무것도 쓰지 않는다.** SQLite는 `immutable=1` URI로 열고, WAL이 비어 있지 않을 때만 임시 폴더의 복사본을 연다. 일반 읽기 전용으로 열어도 `-shm`/`-wal`이 생긴다.
- 인증 파일(`oauth_creds.json`, `auth.json`, `.credentials.json` 등)은 읽지 않는다.
- 색은 `src/tui/theme.rs`의 검증된 팔레트만 쓴다(Claude 주황, Codex 파랑, agy 청록. 색각 이상 검사 통과). 도구 색은 마커·막대·선에만 쓰고, 글자는 중립색으로 쓴다. 상태 색(경고·위험)은 아이콘과 글자를 함께 쓴다.
- 화면은 60~220칸 어디서도 넘치거나 패닉하지 않아야 한다. 렌더 테스트가 여러 크기를 검사한다.
- 집계 방식을 바꾸면 Python 등으로 독립 계산해서 숫자를 대조한다.

## 작업 방식

- 공통 워크플로(`~/.claude/skills/workflow`)를 따른다: `orch quota` 단계에 따라 조사는 agy, 실행·검토는 codex에게 넘긴다.
- codex 샌드박스는 `.git`이 읽기 전용이라 커밋하지 못한다. codex는 작업 트리에 수정만 남기고, claude가 검증한 뒤 커밋한다.
- 커밋 메시지는 `feat:` / `fix:` / `docs:` 접두사를 쓰고 영어로 쓴다.
- **작업 기록은 이 파일의 「작업 기록」에 최신순으로 남긴다.** 날짜, 한 일, 결정, 남은 문제를 적는다.

## 작업 기록

### 2026-11-28
- **v0.3 대시보드** (`05ae300`)
  - 사용자 피드백: "htop을 너무 모방했다. 전체 집계와 도구별 남은 사용량을 실시간으로, 그래프로 꾸며라."
  - 화면: 오늘 합계를 큰 블록 숫자로, 60분 실시간 선 그래프, 도구 카드(남은 5h·주간 %, 남은 토큰 추정, 소진 ETA, 실시간 소모율), 아래 2×2(일별 누적·오늘 토큰 구성·시간대 히트맵·상위 모델). 세션 표는 Tab 뒤로 옮겼다.
  - 분담: claude가 명세와 검증, codex가 구현(테스트 38개, Python 독립 대조), agy가 agy 할당량 출처 조사.
  - 남은 토큰 추정 = 공식 창 안 토큰 ÷ 사용% × 남은%. ETA는 5분 평균 소모율 기준이다.
- **agy 남은 양 연결** (`296c92a`)
  - agy 조사로 `/usage` 명령을 찾았고, claude가 턴·토큰 0과 새 대화가 없음을 확인했다. 60초마다 백그라운드에서 조회한다.
  - codex 구현에서 빠진 점을 claude가 고쳤다: `--log-file`을 주지 않으면 실행할 때마다 agy `log/`에 새 파일(약 11KB)이 생긴다. 이제 임시 폴더에 쓰고 지운다(실측 45→45개).
  - 카드의 `now`를 ETA와 같은 5분 평균으로 바꿨다. 헤더에 "가장 먼저 바닥나는 한도"를 넣었다.
- **v0.2 htop형 TUI** (`dd3b254`, 검토 수정 `83d62a4`)
  - 증분 스캐너를 도입해 재스캔이 약 4ms로 줄었다.
  - codex 검토에서 로그 교체 감지, 정렬 동률 고정을 고쳤다.
- **v0.1 한 번 출력하고 끝나는 CLI** (`dca9e4e`, 검토 수정 `048b0be`)
  - 요구사항을 잘못 이해했다. 사용자는 계속 떠 있는 실시간 화면을 원했다.
- **결정**
  - Claude 남은 양은 statusline이 남기는 `usage.json`에서 읽는다.
  - Codex 집계는 누적 차이 방식으로 한다(Python 재현값 1,543,102,754와 일치).
  - agy 남은 양은 `agy /usage`로 읽는다.
- **남은 문제**
  - v0.1이 agy DB를 일반 읽기 전용으로 열어서 agy 대화 폴더 두 곳에 `-shm`/빈 `-wal` 225쌍(21:05, 21:20 생성)을 만들었다. 지우려면 사용자 허락이 필요하다(아직 받지 않음).
  - `orch close`는 `.runs/`를 통째로 지운다. 다음 워커의 입력 파일은 close 뒤에 써야 한다.
