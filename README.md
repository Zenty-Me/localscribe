# LocalScribe — Windows 本地实时语音转写与 AI 结构化笔记工作台

面向 Windows 10/11 x64 的本地实时字幕、历史记录与 AI 结构化笔记桌面端（**Rust + Tauri 2 + Vue 3 + SQLite**）。  
戴耳机看网课/听会议且关闭麦克风时，直接通过 **Windows WASAPI 共享模式回环** 捕获系统播放声音，经 Silero VAD v6.3 逐窗语音检测、实时 AGC 增益与 WSOLA 倍速补偿（1.0×–2.0×），由 `sherpa-onnx` v2.0.4（支持 **NVIDIA CUDA 12 GPU 自动加速 / CPU 自动回退**）实时输出高准确率中英字幕，并支持接入任意主流大模型将转写稿一键整理为结构化 Markdown 笔记。

## 核心特性

- **系统回环零麦克风采集**：基于 WASAPI Loopback 直接录制系统播放音频，不保留原始录音，仅持久化文字与必要时间轴元数据。
- **多语音模型 & GPU 加速**：
  - 支持 **Qwen3-ASR 0.6B（旗舰 LLM 语音大模型，推荐 GPU）**、**SenseVoice-Small**、**Paraformer 流式中英双语** 与 **Whisper** 等多套模型；
  - 检测到本机 CUDA 12 + cuDNN 9 运行库与 NVIDIA GPU 时自动启用 GPU 推理，否则平滑回退 CPU。
- **倍速网课专项优化**：内置实时 AGC 自动音量均衡与 **WSOLA 1.25× / 1.5× / 1.75× / 2.0×** 变速不变调补偿，高倍速播放依然清晰识别。
- **历史会话全功能管理**：支持标题与全文 SQLite 联合搜索、首句摘要预览、自动标题与行内重命名、筛选（全部 / 有字幕 / 空会话）、一键清理空会话、批量删除、段落修订与乐观锁（CAS）冲突对比、以及 **Markdown / TXT / JSON / SRT** 原子导出。
- **AI 结构化 Markdown 笔记（Markdown + Intelligent UI）**：
  - 原生支持 **OpenAI 兼容接口**、**Anthropic Claude 原生**、**Google Gemini 原生**，内置 DeepSeek、OpenAI、Claude、Gemini、通义千问、Kimi、智谱 GLM、火山方舟豆包、SiliconFlow、OpenRouter、本地 Ollama / LM Studio 等 13 套一键预设；
  - 支持实时流式生成、超长转写稿自动分段汇总、多版本持久化保存（SQLite `session_notes` 表）、**原始字幕 / AI 笔记 / 分栏对照**切换、智能卡片（TL;DR 摘要、关键要点、可勾选并回写 Markdown `- [x]` 的行动项、术语速查、章节目录）以及可点击 `[mm:ss]` 时间戳直跳并高亮原始段落；
  - API Key 仅保存于本机 `%LOCALAPPDATA%\LocalScribe\data\ai_config.json`，使用本地 Ollama 时全程离线。

## 目录结构

- `crates/protocol` — 跨 Crate 共享 DTO、错误码、事件、AI 笔记模型与 Trait 契约
- `crates/capture` — Windows WASAPI 共享模式回环采集、音频格式解码与 WAV/Mock 源
- `crates/audio` — Rubato 16kHz 重采样、实时 AGC、WSOLA 倍速补偿、QPC 单调时间轴与 VAD 分段状态机
- `crates/asr` — `onnxruntime.dll` 1.28.2 与 `sherpa-onnx-c-api.dll` 2.0.4 动态加载单例、CUDA/CPU 检测、Silero VAD 与多模型 ASR 适配器
- `crates/storage` — SQLite 单写线程（WAL + 外键）、8 表迁移（含 `session_notes`）、修订/CAS 冲突控制与原子导出
- `crates/models` — 模型清单、在线校验下载（HF Mirror / 官方 / 自定义 HTTPS）、离线目录/`.tar.bz2` 导入与原子激活
- `crates/session` — 单串行控制 Actor、多线程实时转写管线、未保存数据保护与优雅关闭排空
- `apps/desktop` — Tauri 2 宿主壳层（单次路径授权、关闭排空、全主流 LLM 流式引擎）与 Vue 3 桌面界面
- `apps/bench` — 命令行回环采集、模型管理与 WAV 基准测试工具
- `scripts/prepare-runtime.ps1` — 拉取并校验官方 Windows x64 原生 DLL 与 `silero_vad.onnx`

## 快速运行与构建

### 环境要求
- Windows 10/11 x64
- Rust toolchain（edition 2024）
- Node.js 20+ 与 `pnpm`

### 1. 准备原生运行库（首次克隆或切换机器时执行）
```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\prepare-runtime.ps1
```
将在 `apps\desktop\src-tauri\resources\native\win-x64\` 中校验落盘 `sherpa-onnx-c-api.dll`、`onnxruntime.dll`、`onnxruntime_providers_shared.dll` 和 `silero_vad.onnx`（如需 GPU 加速，可在同目录补充 CUDA 12 / cuDNN 9 便携运行库）。

### 2. 安装前端依赖并启动/构建桌面端
```powershell
pnpm --dir apps/desktop install

# 开发模式
pnpm --dir apps/desktop tauri dev

# 发布版构建（输出 target\release\localscribe-desktop.exe）
pnpm --dir apps/desktop tauri build --no-bundle
```
如需生成 Windows NSIS 安装包，去掉 `--no-bundle` 即可。  
首次打开界面后，在「模型管理」页面一键下载语音模型（默认支持 `HF Mirror` 国内加速）或离线导入，即可开始本地转写；在「历史记录 → 配置 AI 模型」填入任意大模型 API Key（或选择本地 Ollama）即可一键整理结构化 Markdown 笔记。

### 3. 命令行工具 `localscribe-bench`
```powershell
# 查看系统渲染音频设备与原生运行库状态
.\target\release\localscribe-bench.exe devices
.\target\release\localscribe-bench.exe runtime

# 命令行下载或离线导入模型（与桌面端共享 %LOCALAPPDATA%\LocalScribe\models）
.\target\release\localscribe-bench.exe models install --source hf-mirror --precision int8

# 5 秒 WASAPI 回环裸采集诊断
.\target\release\localscribe-bench.exe capture --device default --seconds 5

# 实机回环流式转写并导出 Markdown
.\target\release\localscribe-bench.exe loopback --device default --precision int8 --seconds 30 --export-md out.md

# WAV 文件回放基准
.\target\release\localscribe-bench.exe replay --input sample.wav --precision int8 --json
```

### 4. 运行测试
```powershell
cargo test --workspace
pnpm --dir apps/desktop test
pnpm --dir apps/desktop build
```

## License

[MIT](LICENSE)
