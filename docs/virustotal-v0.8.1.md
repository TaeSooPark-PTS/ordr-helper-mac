# 바이러스 검사 결과서

**ordr_helper_mac v0.8.1** · VirusTotal · 2026년 12월 22일 확인 (한국 시간)

[GitHub 배포 ZIP](https://github.com/TaeSooPark-PTS/ordr-helper-mac/releases/download/v0.8.1/ordr_helper_mac.zip)과 압축을 푼 앱의 실행 파일을 각각 확인했습니다. 두 파일 모두 판정을 반환한 보안 엔진 중 악성으로 탐지한 엔진은 없었습니다.

| 검사 대상 | 악성 탐지 / 판정 엔진 | VirusTotal 원본 보고서 |
| --- | ---: | --- |
| 배포 ZIP | **0/66** | [ZIP 검사 결과](https://www.virustotal.com/gui/file/5326d1d16e14c45a3422a31ebdeb95556913c463eba332b597e6e5de74f265b3/detection) |
| 앱 내부 실행 파일 | **0/59** | [실행 파일 검사 결과](https://www.virustotal.com/gui/file/5a4200005951f747acd7cfc6c940ffa40ad2a7afde48b0630d0bc3acb2a91ab6/detection) |

시간 초과나 분석 실패 등으로 판정을 내리지 못한 엔진은 분모에서 제외됩니다. 아래 화면은 확인 당시의 결과이며 이후 재검사에서 달라질 수 있습니다. 미탐지가 파일의 안전성을 보장하지는 않습니다.

## 1. 배포 ZIP 검사 결과서

`ordr_helper_mac.zip` · 1.12 MB

GitHub 릴리스에 표시된 SHA-256과 다운로드한 ZIP의 SHA-256이 일치했습니다.

```text
5326d1d16e14c45a3422a31ebdeb95556913c463eba332b597e6e5de74f265b3
```

![VirusTotal 배포 ZIP 검사 화면 — 66개 엔진 중 악성 탐지 0건](screenshots/virustotal-v0.8.1-zip.jpg)

## 2. 압축 해제한 실행 파일 검사 결과서

`ordr_helper_mac.app/Contents/MacOS/ordr-helper-mac` · 2.22 MB

macOS 앱 번들 안에서 Apple Silicon과 Intel을 모두 지원하는 실행 파일을 꺼내 별도로 검사했습니다. 실행 파일의 SHA-256은 다음과 같습니다.

```text
5a4200005951f747acd7cfc6c940ffa40ad2a7afde48b0630d0bc3acb2a91ab6
```

![VirusTotal 실행 파일 검사 화면 — 59개 엔진 중 악성 탐지 0건](screenshots/virustotal-v0.8.1-executable.jpg)
