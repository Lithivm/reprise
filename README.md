<p align="center">
  <img src="assets/branding/reprise-wordmark-banner.png" alt="Reprise" width="640">
</p>

<h3 align="center">多源无损音乐下载 · 本地资料库 · 高保真播放器</h3>

<p align="center">
  <a href="README.en.md"><strong>English</strong></a> &nbsp;|&nbsp; <strong>中文</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/license-AGPL--3.0--only-blue.svg" alt="License: AGPL-3.0-only">
  <img src="https://img.shields.io/badge/platform-Windows%20x64-0078D4.svg" alt="Platform: Windows x64">
  <img src="https://img.shields.io/badge/stack-Rust%20%7C%20GPUI%20%7C%20CLI-dea584.svg" alt="Stack: Rust, GPUI, CLI">
  <img src="https://img.shields.io/badge/audio-WASAPI%20%7C%20ASIO%20%7C%20DSD-8b5cf6.svg" alt="Audio: WASAPI, ASIO, DSD">
</p>

Reprise 的解码内核站在开源上游的肩膀上：Apple Music 的 FairPlay 密钥派生与流解密可追溯至 Sorrow 原脚本与 zhaarey/apple-music-downloader，并以 SyngUp/Kotone（MIT）和 SyngUp/Hiro（AGPL-3.0）为行为基准；中文平台本地缓存解密移植自 unlock-music / Aaron-gx/KGG-Decryptor（MIT），在线协议参照 XDflight/NeteaseMusicDownloader（AGPL-3.0），Qobuz 取流参照 loxoron218/qobuz-api（GPL-3.0）。网易云免登录取流则由第三方下载源提供方 **GD音乐台（music.gdstudio.xyz）** 公共 API 支持，遵循 CC BY-NC 4.0（仅供学习交流、禁止商用）。

---

## 1. 多源流媒体无损下载

一个应用打通三个音源，共用统一的下载队列、命名模板、音质优先级与完整性校验：

| 音源 | 可用档位 | 说明 |
| --- | --- | --- |
| **Apple Music** | `lossless-48`（24-bit/48kHz）、`hi-res-96`（24-bit/96kHz）、`hi-res-192`（24-bit/192kHz）、杜比全景声、AAC、自动 | ALAC 无损解密与 ALAC escape 帧修复；按采样率显式分档，可编辑回退链 |
| **Qobuz** | `best`（最高 24-bit/192kHz）、`hires`、`cd`、`mp3` | 需订阅账号；API 签名取流，无流加密 |
| **网易云音乐** | 官方 8 档（标准 / 较高 / 极高 / 无损 / Hi-Res / 高清环绕声 / 沉浸环绕声 / 超清母带） | 官方 eapi 登录取流，或免登录走 GD Studio API；支持歌单、专辑、单曲 |

- **CLI 同样完整**：`reprise run`、`reprise search`、`reprise netease`、`reprise qobuz`、`reprise verify`、`reprise decrypt` 等；`--json` 结构化输出、日志走 stderr、语义化退出码（0 / 1 / 2），便于脚本与 agent 调用。
- 下载自动补齐封面、歌词与标签，并可选择写入 ReplayGain 标签。

## 2. 本地资料库管理

自动扫描本地目录，归并专辑、抓取封面与歌词、测量响度、支持元数据编辑与手工排序；专辑墙默认一行 5 张，窗口最大化后一行 8 张、封面同步放大。

<p align="center">
  <img src="docs/screenshots/library-zh.webp" alt="Reprise 资料库界面" width="1100">
</p>

## 3. WASAPI + ASIO 高保真播放器

信号路径以「不改一个样本」为目标：WASAPI 独占 / 共享与 ASIO（含 ASIO 2.2 Native DSD）双后端，无重采样、无多余 DSP；DoP 1.1 与 Native DSD 位流直通并跳过 ReplayGain / 音量 / PCM 处理；全屏歌词播放带封面取色与轻量律动背景。

<p align="center">
  <img src="docs/screenshots/fullscreen-player.webp" alt="Reprise 全屏歌词播放" width="1100">
</p>

### 格式与输出支持

| 类别 | 支持范围 | 备注 |
| --- | --- | --- |
| PCM 解码 | FLAC、ALAC（M4A/MP4/CAF）、WAV/PCM（16/24/32-bit 整数、32-bit 浮点）、MP3、AAC | 16/24/32-bit 有效位；可选 ReplayGain 2.0 / R128 增益与防削波 |
| DSD 解码 | DSF v1、DFF（DSDIFF 未压缩） | DSD64–DSD1024（44.1/48kHz × 64…× 1024）；不做 DSD→PCM 软解 |
| DSD 输出 | DoP 1.1（`0x05/0xFA` 标记）、Native DSD（ASIO 2.2 `INT8_MSB1/LSB1/NER8`） | 位精确直通；WASAPI 不支持 Native DSD；DoP 仅独占或 ASIO |
| 输出后端 | WASAPI 独占 / 共享、ASIO 2.3（vendored SDK + 自研最小 FFI） | 独占 / ASIO、音量 100%、无 ReplayGain 与下混时保持 bit-perfect |
| 多声道 PCM | 1–8 声道标准平面布局（Mono / Stereo / 3.0 / 4.0 / 3.1 / 5.0 / 4.1 / 5.1 / 6.1 / 7.1） | 设备不支持时可按 ATSC A/52 Lo/Ro 自动下混（默认开，可关闭）；下混不判 bit-perfect |
| 资料库扫描 | `flac` `mp3` `m4a` `mp4` `aac` `wav` `dsf` `dff` | 封面、歌词、ReplayGain 标签与响度扫描 |
| 暂不支持 | Vorbis / Opus / APE / WavPack / WMA / AIFF / MKV、DST 压缩 DSD、DSD 软解、Atmos / 5.1.4 / 7.1.4 高度与对象声道 | — |

---

## 快速开始

1. 下载 GitHub Releases 的 `reprise-windows-x64.zip`，解压到**可写目录**并运行 `Reprise.exe`。设置、状态与下载目录默认按工作目录解析，建议从解压目录启动。
2. 在「设置」中选择外观、下载目录、代理、音质回退链与播放输出设备（含 ASIO 驱动与 DSD 模式）；在「账户」中登录 Apple Music / Qobuz / 网易云，或直接选用 GD Studio 免登录源。
3. 应用内「设置 → 关于与更新」会自动检查 GitHub Releases 并校验压缩包 SHA-256 后自更新。

源码运行（Windows x64）：

```powershell
powershell -ExecutionPolicy Bypass -File scripts/setup-env.ps1
cargo build --release -p reprise-gui     # 或直接双击 build.bat（dev 快速构建）
cargo build --release -p reprise-cli
```

CLI 示例：

```bash
reprise --json search "Kind of Blue"
reprise run --quality hi-res-96 "https://music.apple.com/..." --json
reprise netease song <id> --source auto --json
```

## 许可与第三方声明

- 本项目整体采用 **AGPL-3.0-only**（见 `LICENSE`）；派生自 Kotone 与 KGG-Decryptor 的部分保留 **MIT** 许可与署名（见 `LICENSE-MIT`）。
- ASIO SDK（`third_party/asio-sdk`）为 Steinberg **GPLv3**，随仓库 vendored，仅在 `asio` feature 下编译；ASIO 徽标仅用于表明驱动兼容性，不构成 Steinberg 背书。
- 网易云免登录解析使用 **GD音乐台（music.gdstudio.xyz）** 公共 API，遵循 **CC BY-NC 4.0**：仅供学习交流、禁止商用，第三方服务可能限流或失效。
- 各上游项目的出处与许可详见 `AGENTS.md`「参考来源与移植纪律」及源码头部注释；设计决策与验收记录见 `docs/DESIGN.md`、`docs/PLAYER_SPEC.md`、`DONE.md`。
