# LocalScribe — Windows 本地离线实时转写桌面端

面向 Windows 10/11 x64 的纯本地实时字幕与记录工具（Rust 核心 + Tauri 2 + Vue 3）。戴耳机播放网课/音视频且关闭麦克风时，通过 Windows WASAPI 共享模式回环捕获系统声音，经 Silero VAD v6.3 逐窗语音检测与 `sherpa-onnx` v2.0.4 流式中英双语 Paraformer 实时输出字幕，写入本地 SQLite 并支持 Markdown / TXT / JSON / SRT 原子导出。

## 目录结构
- `crates/protocol` — 跨 Crate 共享 DTO、错误码、事件与 Trait 契约
- `crates/capture` — Windows WASAPI 共享模式回环采集、音频格式解码与 WAV/Mock 源
- `crates/audio` — Rubato 16kHz 重采样、QPC 单调时间轴、300ms 去重前导缓冲与 VAD 分段状态机
- `crates/asr` — `onnxruntime.dll` 1.28.2 与 `sherpa-onnx-c-api.dll` 2.0.4 动态加载单例、Silero VAD 与 Paraformer 适配器
- `crates/storage` — SQLite 单写线程（WAL + 外键）、6 表修订/CAS 冲突控制、`as_of_seq` 一致性快照与四格式原子导出
- `crates/models` — 模型清单、在线校验下载（HF Mirror / 官方 / 自定义 HTTPS）、安全离线目录/`.tar.bz2` 导入与原子激活
- `crates/session` — 单串行控制 Actor、四线程实时转写管线、未保存数据保护与优雅关闭排空
- `apps/desktop` — Tauri 2 宿主壳层（单次路径授权 + 关闭排空）与 Vue 3 桌面界面
- `apps/bench` — 命令行回环采集、模型管理与 WAV 基准测试工具
- `scripts/prepare-runtime.ps1` — 拉取并校验官方 Windows x64 原生 DLL 与 `silero_vad.onnx`

## 快速运行与构建

### 1. 准备原生运行库（首次或切换机器时执行）
```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\prepare-runtime.ps1
```
将在 `apps\desktop\src-tauri\resources\native\win-x64\` 中校验落盘 `sherpa-onnx-c-api.dll`、`onnxruntime.dll`、`onnxruntime_providers_shared.dll` 和 `silero_vad.onnx`。

### 2. 启动桌面应用
- **开发模式**：
  ```powershell
  pnpm --dir apps/desktop tauri dev
  ```
- **发布版构建与运行**：
  ```powershell
  pnpm --dir apps/desktop tauri build --no-bundle
  ```
  构建完成后可直接双击运行 `target\release\localscribe-desktop.exe`（同目录 `native\win-x64` 已就位，前端静态资源已嵌入；如需 NSIS 安装包可去掉 `--no-bundle`）。
- 首次打开界面后，在「模型管理」页面点击一键下载（默认 `HF Mirror` 国内加速，约 237 MB INT8）或导入本地模型目录/`.tar.bz2`，完成后即可断网使用全部实时转写、历史查阅、编辑与导出功能。

### 3. 命令行工具 `localscribe-bench`
```powershell
# 查看系统渲染音频设备与原生运行库状态
.\target\release\localscribe-bench.exe devices
.\target\release\localscribe-bench.exe runtime

# 命令行下载或离线导入模型（与桌面端共享 %LOCALAPPDATA%\LocalScribe\models）
.\target\release\localscribe-bench.exe models install --source hf-mirror --precision int8

# 5 秒 WASAPI 回环裸采集诊断（M0）
.\target\release\localscribe-bench.exe capture --device default --seconds 5

# 实机回环流式转写并导出 Markdown
.\target\release\localscribe-bench.exe loopback --device default --precision int8 --seconds 30 --export-md out.md

# WAV 文件回放基准（M1 A/B 对照）
.\target\release\localscribe-bench.exe replay --input sample.wav --precision int8 --json
```

### 4. 离线全量测试
```powershell
cargo test --workspace --offline
pnpm --dir apps/desktop test
pnpm --dir apps/desktop build
```
