# ordr_helper_mac

**[최신 macOS 앱 바로 다운로드 (.zip)](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/latest/download/ordr_helper_mac.zip)** · macOS 14 이상 · Apple Silicon 및 Intel 공용

**macOS용 초경량 원랜디(ORDR) 실시간 조합도우미 브릿지** (Zero-crate Rust + 최소한의 C/Objective-C macOS 메뉴바 앱)

Windows 전용인 공식 `tmo.gg` 데스크톱 로컬 브릿지 프로토콜(`http://127.0.0.1:25625`)과 호환되도록 **독립적으로 작성한 오픈소스(MIT)** 프로젝트입니다. macOS에서 워크래프트 III(Reforged) 원랜디를 플레이할 때 `https://tmo.gg/g/ord/build-helper` 웹과 실시간으로 유닛·기록지침·변질 밴·⚒ 조합 명령어를 연동해 줍니다.

> **비공식 오픈소스 안내 (Disclaimer & Open License)**
> - 본 프로젝트는 Blizzard Entertainment 및 TMO.GG와 공식 제휴되지 않은 독립 오픈소스 프로젝트입니다.
> - **MIT 라이선스**로 공개되어 있으므로, TMO.GG 개발팀이나 macOS 커뮤니티 누구나 무료로 사용·포크·참고·공식 클라이언트에 통합하셔도 됩니다.
> - 게임 파일 수정, 코드 인젝션, 메모리 쓰기를 일절 수행하지 않는 **100% 읽기 전용(Read-Only)** 구조입니다.
> - 다만 본 소프트웨어는 Blizzard Entertainment가 공식 보증하는 프로그램이 아니며, 모든 사용에 따른 책임은 사용자 본인에게 있습니다. (MIT 라이선스 기준 "AS IS" 제공)

---

## 주요 기능

- **초경량 네이티브 미니 GUI & 메뉴바 앱 (`src/menubar.m`)**
  - 외부 의존성 0개 (Zero-crate Rust), Universal 2 실행 파일 약 1.2 MB (Electron/Chromium 번들 없음).
  - 앱 실행 시 다크/라이트 모드 자동 적응 미니 상태창이 열리며, 창을 닫아도 상단 메뉴바(`○ ORDR` / `● N기`)에서 백그라운드로 계속 동작합니다.
- **온디맨드 `WKWebView` 반투명 오버레이 & 전역 단축키 (`src/menubar.m`)**
  - 상태창/메뉴바 또는 전역 단축키 **`⌥⌘O`** 로 macOS 내장 `WKWebView`를 온디맨드 생성해 워3 창 위에 항상 위(`Always on Top`)로 띄웁니다. 오버레이를 닫으면 `WKWebView`를 즉시 해제해 추가 메모리 0 MB로 되돌립니다.
  - **투명도 슬라이더(40~100%)**, **클릭 투과(Click-through · 전역 단축키 `⌥⌘T`)**, **창 위치·크기 자동 기억** 지원 (권한 불필요 `Carbon` 전역 단축키, 창 모드 / 테두리 없는 전체화면 권장).
- **원랜디 퀵 명령어 바 (`src/menubar.m`)**
  - `-시야 160`, `-시야 180`, `-조합`, `-save`, `-확률` 등 자주 쓰는 명령어를 오버레이 상단·상태창에서 1클릭으로 복사/자동 입력(사용자 커스텀 편집 지원).
- **외부 패치 규칙 핫리로드 (`src/rules.rs`)**
  - `~/Library/Application Support/ordr_helper_mac/addon_rules.json`을 생성·수정하면 원랜디 신규 패치로 추가된 기록지침(`AI22` 등)·오로성·어빌리티 코드를 앱 재빌드 없이 2초 내 자동 반영합니다.
  - JSON 문법 오류가 있으면 **오류 위치(행·열)를 상태창/메뉴바에 표시**하고 직전 규칙을 그대로 유지합니다. 형식이 잘못된 개별 항목은 건너뛰고 `잘못된 항목 N개 무시`로 알려 줍니다.
- **하드코딩 없는 동적 Mach-O 오프셋 & 난독화 키 스캐너 (`src/scanner.rs`)**
  - `Warcraft III` 실행 시 실제 바이너리에서 Itanium RTTI(`5CUnit`, `InstanceGenerator<CUnit>`)와 JASS 네이티브 테이블(`GetLocalPlayer`, `GetUnitTypeId`, `GetOwningPlayer`, `IsUnitHidden`, `IsUnitIllusion`, `IsUnitType`, `SetUnitVertexColor`, `GetUnitX`, `GetUnitAbilityLevel`, `UnitItemInSlot`, `GetStartLocationX`, `GetPlayerStartLocation`, `GetPlayerSlotState`, `RemovePlayer`, `SetPlayerAbilityAvailable`)을 자동 역추적합니다.
  - `CGameWar3*`, `CDataAllocator<CUnit>*`의 64비트 포인터 난독화(`add`/`xor`/`rol`/`ror`) 키까지 심볼릭 평가기로 동적 추출하므로 워3 마이너 패치에도 앱 수정 없이 자동 대응합니다(스캔 약 65ms).
- **100% 읽기 전용 Mach VM 실시간 동기화 (`src/machvm.c`, `src/reader.rs`)**
  - `task_for_pid` + `mach_vm_read_overwrite`로 읽기만 수행하며 게임 메모리/파일을 수정하지 않습니다.
  - 보유 유닛, 변질 모드 밴 유닛(`0x262626`), 오로성 3종, 특수 진화체(`2enA`), 인벤토리 아이템(`AI00~AI03`), 플레이어 테크트리 기록지침(`CPlayerTechtree` `AI00~AI21`, 원랜디/비원랜디 자동 판별), 핵심 어빌리티를 실시간으로 감지합니다.
- **공식 `tmo.gg` 조합도우미 웹 브릿지 & ⚒ 하이브리드 채팅 입력 (`src/server.rs`, `src/menubar.m`)**
  - `http://127.0.0.1:25625` (`/status`, `/warcraft3/datas`, `/warcraft3/postchat/:cmd`) 로컬 브릿지 제공.
  - 보안: `Host`는 `127.0.0.1` / `localhost` / `[::1]`과 **정확히 일치**할 때만 허용하고(DNS 리바인딩 차단), Origin은 `https://tmo.gg` / `https://www.tmo.gg`만 허용합니다. 클립보드·키 입력이 일어나는 `postchat`은 **TMO.GG Origin이 있는 요청만** 처리하므로, 다른 웹사이트의 `<img>` 태그 등으로는 실행되지 않습니다. 읽기 전용 엔드포인트(`/status`, `/datas`)는 로컬 도구용으로 Origin 없이도 응답합니다.
  - **기본 모드 (OFF · 권한 불필요)**: 웹에서 ⚒ 버튼 클릭 시 조합 명령어(예: `레베카조합`)를 클립보드에 자동 복사합니다. 워3 채팅창에서 `Enter` → `Ctrl+V` → `Enter`로 바로 붙여넣기 할 수 있습니다.
  - **선택 토글 (`⚒ 채팅 자동 입력` ON)**: 메뉴바에서 켜고 macOS `손쉬운 사용(Accessibility)` 권한을 허용하면, ⚒ 클릭 시 클립보드 복사 → 워3 창 활성화 확인 → `Enter` → `Ctrl+V` → `Enter`까지 자동 입력하고, 입력이 끝나면 **원래 클립보드 내용을 복원**합니다(그 사이 다른 것을 복사했다면 덮어쓰지 않음). 권한이 없거나 워3 창 전환에 실패하면 키를 보내지 않고 클립보드 복사로 안전하게 폴백합니다.
- **자동 클리어 기록 & 통계 뷰어 (`src/clears.rs`, `src/menubar_clears.m`)**
  - 저장 경로: `~/Library/Application Support/ordr_helper_mac/clears.json`
  - **이중 자동 감지**: ① 워3 메모리 내 플레이어 승리 판정(`PLAYER_GAME_RESULT_NEUTRAL(3) → VICTORY(0)`) 동적 감지 + ② `CustomMapData` 세이브 파일 감지를 결합해, 클리어 시 플레이 시간·보유 유닛·기록지침·오로성·변질 밴·세이브 스니펫을 자동 기록합니다(한 판당 중복 방지).
  - **오탐 방지**: 게임 중 `-save`처럼 승리 없이 저장된 세이브는 클리어로 기록하지 않습니다. 승리 직전 60초 안의 세이브나 승리 후 세이브만 해당 클리어에 붙고, 승리가 감지되지 않은 경우에는 원랜디 게임이 **끝난 뒤** 새로 저장된 세이브만 클리어로 인정합니다.
  - 게임 도중에 앱을 켠 판은 플레이 시간이 일부만 측정되므로 `≥12:34`처럼 표시하고 최단/평균 통계에서 제외합니다.
  - `clears.json`이 500건을 넘으면 오래된 기록을 `clears_archive.json`으로 옮깁니다(삭제 없음, 통계 창은 두 파일을 합쳐 표시).
  - 앱 내 **`기록 · 통계 보기`** 창에서 총 클리어 수·최단/평균 클리어 타임·전체 기록 표·세이브코드 1클릭 복사를 지원합니다.
  - **v0.4.0 기록 검색** — 유닛 코드, 기록지침, 오로성, 어빌리티, 진화체, 변질 밴, 감지 방식 또는 날짜(`YYYY-MM-DD`)로 검색합니다. 전체 기간·오늘·최근 7일·최근 30일 중 하나를 선택하고 세이브 코드가 있는 판만 볼 수도 있습니다. 기간은 Mac의 현지 날짜 기준이며 오늘을 포함합니다.
  - 행을 선택하면 아래에서 해당 판의 유닛별 수량과 상세 조합을 확인할 수 있습니다. 상단의 횟수·최단·평균은 화면에 표시된 기록만 집계합니다.
  - **CSV 내보내기**로 현재 결과를 UTF-8 CSV로 저장합니다. 시간은 초 단위이며 부분 측정 여부를 따로 표시합니다. 세이브 코드, 파일 경로, 세션 ID는 제외합니다.
  - 기본 기록 파일의 JSON을 읽을 수 없으면 원본을 보호하기 위해 저장을 중단합니다. 파일을 백업한 뒤 올바른 JSON 배열로 복구하고 현재 판을 수동 저장하세요. 보관 파일만 읽을 수 없는 경우 새 기록은 `clears.json`에 계속 쌓입니다.
- **Mac 로그인 시 자동 실행 (`src/menubar.m`)**
  - 메뉴바·상태창 **`Mac 로그인 시 자동 실행`** 토글로 앱 번들에 포함된 LaunchAgent(`Contents/Library/LaunchAgents/com.ordrhelper.mac.agent.plist`, `--background`)를 macOS `SMAppService`로 등록/해제합니다. 앱을 다른 폴더로 옮겨도 동작하며 `시스템 설정 → 일반 → 로그인 항목`에 표시됩니다. 승인이 필요하면 시스템 설정을 열어 줍니다.
  - 이전 버전이 만든 `~/Library/LaunchAgents/com.ordrhelper.mac.plist`는 첫 실행 시 자동으로 새 방식으로 옮겨집니다. `SMAppService` 등록에 실패하는 환경에서는 이전 방식으로 폴백합니다.

---

## 다운로드 (미리 빌드된 앱)
- [GitHub Releases](../../releases/latest)에서 `ordr_helper_mac.zip`을 받아 압축을 풀고, `ordr_helper_mac.app`을 `/Applications`로 옮긴 뒤 실행하세요.
- 릴리스 zip은 `v*` 태그를 푸시하면 GitHub Actions(`.github/workflows/release.yml`)가 macOS에서 테스트·빌드해 자동으로 올립니다. (바이너리는 더 이상 저장소에 커밋하지 않습니다.)
- 처음 실행 시 "확인되지 않은 개발자" 경고가 뜨면 `시스템 설정 → 개인정보 보호 및 보안 → 확인 없이 열기`를 누르거나, 터미널에서 `xattr -cr ordr_helper_mac.app`을 실행해 주세요.

## 빌드 & 실행 (macOS 14+, Apple Silicon / Intel)

사전 요구사항: Rust toolchain (`cargo`, `rustc`) + Xcode Command Line Tools (`clang`, `codesign`).

```bash
# 1. 유닛 테스트 실행 (설치된 Warcraft III가 있으면 동적 스캐너도 자동 검증)
cargo test --locked --release -- --nocapture
sh tests/history.sh

# 2. macOS 메뉴바 앱 번들 빌드 (기본 출력: ~/Downloads/ordr_helper_mac.app)
sh bundle.sh

# 원하는 경로에 빌드하려면:
sh bundle.sh /Applications/ordr_helper_mac.app

# 배포용 Universal 2 빌드 (rustup의 cargo와 rustc 사용)
rustup target add aarch64-apple-darwin x86_64-apple-darwin
UNIVERSAL=1 sh bundle.sh dist/ordr_helper_mac.app

# 3. 오프셋 동적 스캔 단독 확인
target/release/ordr-helper-mac --scan

# 4. 헤드리스 터미널 모드 실행
target/release/ordr-helper-mac --headless
```

### 버전 관리
- 버전은 `Cargo.toml`의 `version` 한 곳에서만 관리합니다. `/status` 응답, 상태창 버전 표시, `bundle.sh`가 만드는 `Info.plist`의 `CFBundleShortVersionString`이 모두 여기서 채워집니다.

### 사용 방법
1. `ordr_helper_mac.app`을 실행합니다 (상단 메뉴바에 `○ ORDR 대기` 아이콘 표시).
2. Chrome/Safari에서 `https://tmo.gg/g/ord/build-helper`를 엽니다.
3. Warcraft III에서 원랜디 게임을 시작하면 자동으로 연결되어 보유 유닛·기록지침·조합표가 실시간 반영됩니다.

### 문제 해결: `권한 오류` / `task_for_pid 실패 (kr=…)`
앱은 `task_for_pid`로 워3 프로세스의 메모리를 **읽기만** 합니다. macOS가 이 호출을 거부하면 상태창에 `task_for_pid 실패 (kr=5)` 같은 메시지가 표시됩니다.
1. 워3와 앱을 **같은 사용자 계정**으로 실행했는지 확인하세요. `sudo`로 워3를 실행했거나 앱만 다른 계정에서 실행하면 읽을 수 없습니다.
2. 워3를 완전히 종료했다가 다시 켠 뒤, 메뉴에서 `동적 오프셋 · 규칙 재스캔`을 누르세요.
3. 워3 업데이트 직후 `동적 오프셋 스캔 실패`가 표시되면, 앱은 실행 파일이 다시 바뀌거나 재스캔을 요청할 때까지 스캔을 반복하지 않습니다(CPU·디스크 부하 방지). 업데이트가 끝난 뒤 재스캔하세요.
4. Blizzard가 워3 실행 파일에 Hardened Runtime 등 디버거 접근 차단을 적용하면 macOS가 메모리 읽기 자체를 막습니다. 이 경우 앱 쪽 설정으로는 해결할 수 없으니, 오류 코드(`kr=…`)와 워3 버전을 이슈로 남겨 주세요.

---

## 프로젝트 구조

```text
ordr-helper-mac/
├── Cargo.toml         # Zero-dependency Rust 패키지 설정
├── build.rs           # C / Objective-C macOS 브릿지 컴파일
├── Info.plist         # LSUIElement 메뉴바 앱 메타데이터 (버전은 bundle.sh가 Cargo.toml에서 채움)
├── bundle.sh          # .app 번들 생성 및 ad-hoc 서명 스크립트
├── macos/             # 앱 번들에 들어가는 로그인 항목 LaunchAgent plist
├── .github/workflows/ # CI (macOS 빌드·테스트·스모크 테스트) / 태그 릴리스
├── tests/             # AppKit 기록 창, 검색·통계 및 CSV 회귀 테스트
├── LICENSE            # MIT License
└── src/
    ├── main.rs        # 엔트리포인트, 폴링 루프 (각 모듈 테스트는 모듈 안 #[cfg(test)])
    ├── json.rs        # 공용 제로-크레이트 JSON 파서·이스케이퍼
    ├── rules.rs       # 외부 addon_rules.json 핫리로드 엔진
    ├── scanner.rs     # 하드코딩 없는 Mach-O 동적 오프셋·복호화 키 스캐너
    ├── reader.rs      # 읽기 전용 Mach VM 워3 상태·유닛·테크트리·승리 판정 리더
    ├── clears.rs      # 승리/CustomMapData 이중 감지 자동 클리어 기록기 (clears.json)
    ├── server.rs      # 127.0.0.1:25625 로컬 HTTP 브릿지 (CORS/PNA/Origin 보안)
    ├── machvm.c       # 최소 C Mach VM (task_for_pid / mach_vm_read_overwrite)
    ├── menubar_internal.h # Objective-C 공용 선언 (컨트롤러 인터페이스·상수·헬퍼)
    ├── menubar.m          # Cocoa 메뉴바·미니 GUI·전역 단축키·퀵 명령어·설정·FFI
    ├── menubar_overlay.m  # 온디맨드 WKWebView 오버레이
    ├── clear_history.h/.m # 기록 파일 읽기, 검색 및 CSV 내보내기
    ├── menubar_clears.m   # 클리어 기록 & 통계 창
    ├── menubar_chat.m     # ⚒ 클립보드 복사·워3 자동 입력·클립보드 복원
    └── menubar_login.m    # 로그인 시 자동 실행 (SMAppService + 레거시 폴백)
```
