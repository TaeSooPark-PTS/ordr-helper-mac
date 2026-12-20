# ordr_helper_mac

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
  - 외부 의존성 0개 (Zero-crate Rust), 최종 바이너리 약 500 KB (Electron/Chromium 번들 없음).
  - 앱 실행 시 다크/라이트 모드 자동 적응 미니 상태창이 열리며, 창을 닫아도 상단 메뉴바(`○ ORDR` / `● N기`)에서 백그라운드로 계속 동작합니다.
- **온디맨드 `WKWebView` 반투명 오버레이 & 전역 단축키 (`src/menubar.m`)**
  - 상태창/메뉴바 또는 전역 단축키 **`⌥⌘O`** 로 macOS 내장 `WKWebView`를 온디맨드 생성해 워3 창 위에 항상 위(`Always on Top`)로 띄웁니다. 오버레이를 닫으면 `WKWebView`를 즉시 해제해 추가 메모리 0 MB로 되돌립니다.
  - **투명도 슬라이더(40~100%)**, **클릭 투과(Click-through · 전역 단축키 `⌥⌘T`)**, **창 위치·크기 자동 기억** 지원 (권한 불필요 `Carbon` 전역 단축키, 창 모드 / 테두리 없는 전체화면 권장).
- **원랜디 퀵 명령어 바 (`src/menubar.m`)**
  - `-시야 160`, `-시야 180`, `-조합`, `-save`, `-확률` 등 자주 쓰는 명령어를 오버레이 상단·상태창에서 1클릭으로 복사/자동 입력(사용자 커스텀 편집 지원).
- **외부 패치 규칙 핫리로드 (`src/rules.rs`)**
  - `~/Library/Application Support/ordr_helper_mac/addon_rules.json`을 생성·수정하면 원랜디 신규 패치로 추가된 기록지침(`AI22` 등)·오로성·어빌리티 코드를 앱 재빌드 없이 2초 내 자동 반영합니다.
- **하드코딩 없는 동적 Mach-O 오프셋 & 난독화 키 스캐너 (`src/scanner.rs`)**
  - `Warcraft III` 실행 시 실제 바이너리에서 Itanium RTTI(`5CUnit`, `InstanceGenerator<CUnit>`)와 JASS 네이티브 테이블(`GetLocalPlayer`, `GetUnitTypeId`, `GetOwningPlayer`, `IsUnitHidden`, `IsUnitIllusion`, `IsUnitType`, `SetUnitVertexColor`, `GetUnitX`, `GetUnitAbilityLevel`, `UnitItemInSlot`, `GetStartLocationX`, `GetPlayerStartLocation`, `GetPlayerSlotState`, `RemovePlayer`, `SetPlayerAbilityAvailable`)을 자동 역추적합니다.
  - `CGameWar3*`, `CDataAllocator<CUnit>*`의 64비트 포인터 난독화(`add`/`xor`/`rol`/`ror`) 키까지 심볼릭 평가기로 동적 추출하므로 워3 마이너 패치에도 앱 수정 없이 자동 대응합니다(스캔 약 65ms).
- **100% 읽기 전용 Mach VM 실시간 동기화 (`src/machvm.c`, `src/reader.rs`)**
  - `task_for_pid` + `mach_vm_read_overwrite`로 읽기만 수행하며 게임 메모리/파일을 수정하지 않습니다.
  - 보유 유닛, 변질 모드 밴 유닛(`0x262626`), 오로성 3종, 특수 진화체(`2enA`), 인벤토리 아이템(`AI00~AI03`), 플레이어 테크트리 기록지침(`CPlayerTechtree` `AI00~AI21`, 원랜디/비원랜디 자동 판별), 핵심 어빌리티를 실시간으로 감지합니다.
- **공식 `tmo.gg` 조합도우미 웹 브릿지 & ⚒ 하이브리드 채팅 입력 (`src/server.rs`, `src/menubar.m`)**
  - `http://127.0.0.1:25625` (`/status`, `/warcraft3/datas`, `/warcraft3/postchat/:cmd`) 로컬 브릿지 제공 (`https://tmo.gg` / `https://www.tmo.gg` Origin 및 Localhost Host만 허용).
  - **기본 모드 (OFF · 권한 불필요)**: 웹에서 ⚒ 버튼 클릭 시 조합 명령어(예: `레베카조합`)를 클립보드에 자동 복사합니다. 워3 채팅창에서 `Enter` → `Ctrl+V` → `Enter`로 바로 붙여넣기 할 수 있습니다.
  - **선택 토글 (`⚒ 채팅 자동 입력` ON)**: 메뉴바에서 켜고 macOS `손쉬운 사용(Accessibility)` 권한을 허용하면, ⚒ 클릭 시 클립보드 복사 → 워3 창 활성화 확인 → `Enter` → `Ctrl+V` → `Enter`까지 자동 입력합니다. 권한이 없거나 워3 창 전환에 실패하면 키를 보내지 않고 클립보드 복사로 안전하게 폴백합니다.
- **자동 클리어 기록 & 통계 뷰어 (`src/clears.rs`, `src/menubar.m`)**
  - 저장 경로: `~/Library/Application Support/ordr_helper_mac/clears.json`
  - **이중 자동 감지**: ① 워3 메모리 내 플레이어 승리 판정(`PLAYER_GAME_RESULT_NEUTRAL(3) → VICTORY(0)`) 동적 감지 + ② `CustomMapData` 새 세이브/클리어 파일 생성 감지를 결합해, 클리어 시 플레이 시간·보유 유닛·기록지침·오로성·변질 밴·세이브 스니펫을 자동 기록합니다(한 판당 중복 방지).
  - 앱 내 **`기록 · 통계 보기`** 창에서 총 클리어 수·최단/평균 클리어 타임·전체 기록 표·세이브코드 1클릭 복사를 지원합니다.
- **Mac 로그인 시 자동 실행 (`src/menubar.m`)**
  - 메뉴바·상태창 **`Mac 로그인 시 자동 실행`** 토글로 `~/Library/LaunchAgents/com.ordrhelper.mac.plist` (`--background`)를 깔끔하게 등록/해제합니다.

---

## 다운로드 (미리 빌드된 앱)
- [dist/ordr_helper_mac.zip](dist/ordr_helper_mac.zip) 또는 GitHub Releases(`v0.3.0`)에서 압축을 풀고 `ordr_helper_mac.app`을 실행하세요.
- 처음 실행 시 "확인되지 않은 개발자" 경고가 뜨면 `시스템 설정 → 개인정보 보호 및 보안 → 확인 없이 열기`를 누르거나, 터미널에서 `xattr -cr ordr_helper_mac.app`을 실행해 주세요.

## 빌드 & 실행 (macOS 14+, Apple Silicon / Intel)

사전 요구사항: Rust toolchain (`cargo`, `rustc`) + Xcode Command Line Tools (`clang`, `codesign`).

```bash
# 1. 유닛 테스트 실행 (설치된 Warcraft III가 있으면 동적 스캐너도 자동 검증)
cargo test --release -- --nocapture

# 2. macOS 메뉴바 앱 번들 빌드 (기본 출력: ~/Downloads/ordr_helper_mac.app)
sh bundle.sh

# 원하는 경로에 빌드하려면:
sh bundle.sh /Applications/ordr_helper_mac.app

# 3. 오프셋 동적 스캔 단독 확인
target/release/ordr-helper-mac --scan

# 4. 헤드리스 터미널 모드 실행
target/release/ordr-helper-mac --headless
```

### 사용 방법
1. `ordr_helper_mac.app`을 실행합니다 (상단 메뉴바에 `○ ORDR 대기` 아이콘 표시).
2. Chrome/Safari에서 `https://tmo.gg/g/ord/build-helper`를 엽니다.
3. Warcraft III에서 원랜디 게임을 시작하면 자동으로 연결되어 보유 유닛·기록지침·조합표가 실시간 반영됩니다.

---

## 프로젝트 구조

```text
ordr-helper-mac/
├── Cargo.toml         # Zero-dependency Rust 패키지 설정
├── build.rs           # C / Objective-C macOS 브릿지 컴파일
├── Info.plist         # LSUIElement 메뉴바 앱 메타데이터
├── bundle.sh          # .app 번들 생성 및 ad-hoc 서명 스크립트
├── LICENSE            # MIT License
└── src/
    ├── main.rs        # 엔트리포인트, 폴링 루프, 유닛 테스트
    ├── json.rs        # 공용 제로-크레이트 JSON 파서·이스케이퍼
    ├── rules.rs       # 외부 addon_rules.json 핫리로드 엔진
    ├── scanner.rs     # 하드코딩 없는 Mach-O 동적 오프셋·복호화 키 스캐너
    ├── reader.rs      # 읽기 전용 Mach VM 워3 상태·유닛·테크트리·승리 판정 리더
    ├── clears.rs      # 승리/CustomMapData 이중 감지 자동 클리어 기록기 (clears.json)
    ├── server.rs      # 127.0.0.1:25625 로컬 HTTP 브릿지 (CORS/PNA/Origin 보안)
    ├── machvm.c       # 최소 C Mach VM (task_for_pid / mach_vm_read_overwrite)
    └── menubar.m      # Cocoa 메뉴바·미니 GUI·전역 단축키·온디맨드 오버레이·클리어 통계 뷰어
```
