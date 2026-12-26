# LocalScribe 工程架构与并行开发契约（冻结版 v1.0）

本文档由主协调 Agent 与 Codex 两轮技术评审后冻结，作为所有并行开发 Worker（`pi`）的唯一工程真相源。任何跨 Crate 公开类型、IPC 字段或文件所有权变更必须向主协调提出，禁止 Worker 擅自修改共享文件。

## 1. 目标与范围
构建面向 Windows 10/11 x64 的完整可用离线实时转写桌面成品与命令行基准工具：
- **核心链路**：Windows WASAPI 共享模式回环采集 → 有界 SPSC 环形缓冲 → Rubato 16kHz 重采样 + Silero VAD v6.3 逐窗语音检测 → `sherpa-onnx` v2.0.4 流式中英双语 Paraformer 识别 → SQLite 单写线程持久化 → Tauri 2 + Vue 3 实时字幕界面与 Markdown/TXT/JSON/SRT 导出。
- **开箱体验**：CPU 原生动态库（`sherpa-onnx-c-api.dll`、`onnxruntime.dll` 1.28.2、`onnxruntime_providers_shared.dll`）与 `silero_vad.onnx` 随基础包预置在 `native/win-x64`；首次启动通过引导页一键下载（支持 `hf-mirror` / `huggingface` / 自定义 HTTPS）或离线导入目录 / `.tar.bz2` 并进行内置 SHA256 校验后原子激活。

## 2. 原生推理与运行时锁定（方案 C）
- **`onnxruntime.dll` 1.28.2 进程级共享**：
  - `ort = { version = "=2.0.0-rc.15", default-features = false, features = ["load-dynamic", "api-28"] }`
  - `NativeRuntime` 全局单例（`OnceLock`）负责按序初始化：
    1. 校验 `runtime_dir` 下所需文件存在性与 SHA256（来自 `runtime-manifest.json` 或内置常量）。
    2. 串行调用 `ort::init_from(ort_dll_path)?.with_telemetry(false).build()?`，**强持有返回的 `ort::Environment` 直到进程退出**（`rc.15` 内部 `CURRENT_ENV` 为 `OnceLock<Weak>`，丢弃强引用将无法重建）。
    3. 动态加载 `sherpa-onnx-c-api.dll`（`libloading`），验证导出符号与 `GetVersionStr`/`GetOnnxruntimeVersionStr`，常驻内存不手动 `FreeLibrary`。
    4. 禁止静默回退；缺 DLL、加载失败、架构不匹配、版本不符时返回结构化 `AppError`，且应用仍可正常打开历史记录与导出功能。
- **Silero VAD v6.3**：
  - 16 kHz、每窗 512 个新增样本 + 上一次末尾 64 个上下文样本 = `input: f32[1, 576]`，`state: f32[2, 1, 128]`，`sr: i64` 标量 `16000`。
  - 输出概率 `f32` 与新 `stateN`。首次清零，缺口/暂停/新 span 重置，正常句界不重置。CPU 单线程（`intra_threads = 1`）。
- **Paraformer 流式识别**：
  - `sherpa-onnx` v2.0.4 C API（结构体布局严格对齐 `crates/asr/vendor/c-api.h`）。
  - 参数：`sample_rate = 16000`, `feature_dim = 80`, `provider = "cpu"`, `decoding_method = "greedy_search"`, `enable_endpoint = 0`, 默认 `num_threads = 2`。
  - 输入 `[-1.0, 1.0]` f32 样本。每段独立 `OnlineStream`，喂样后 `while is_ready { decode }`，取文本并保留最后非空结果。
  - **关键收尾顺序**：送完余样并解码正常块 → `SherpaOnnxOnlineStreamSetOption(stream, "is_final", "1")` → `SherpaOnnxOnlineStreamInputFinished(stream)` → `while is_ready { decode }` → 读取末次结果一次 → 销毁 stream。任何推理失败严禁把 partial 伪装成 committed。

## 3. Workspace 分层与目录所有权

```text
localscribe/
  Cargo.toml                    # [主协调独占]
  Cargo.lock                    # [主协调独占]
  docs/ARCHITECTURE.md          # [主协调独占]
  models/manifest.json          # [主协调独占]
  scripts/prepare-runtime.ps1   # [主协调独占]
  crates/
    protocol/                   # [主协调冻结] 全部 DTO、AppError、Event、Trait
    capture/                    # [Wave 1 - pi-capture] crates/capture/{src,tests}
    audio/                      # [Wave 1 - pi-audio]   crates/audio/{src,tests}
    asr/                        # [Wave 1 - pi-asr]     crates/asr/{src,tests} (vendor/c-api.h 只读)
    storage/                    # [Wave 1 - pi-storage] crates/storage/{src,tests,migrations}
    models/                     # [Wave 1 - pi-models]  crates/models/{src,tests}
    session/                    # [Wave 2 - pi-session] crates/session/{src,tests}
  apps/
    bench/                      # [Wave 2 - pi-bench]   apps/bench/{src,tests}
    desktop/
      package.json, tsconfig*, vite.config.ts, index.html, src/types/protocol.ts  # [主协调冻结]
      src/{views,components,stores,services,styles}, src/App.vue, tests/          # [Wave 2 - pi-ui]
      src-tauri/tauri.conf.json, Cargo.toml, capabilities/                        # [主协调冻结]
      src-tauri/{src,tests}                                                       # [Wave 2 - pi-tauri]
```

## 4. 关键工程不变量
1. **Wire 协议与序列化**：
   - 所有跨边界结构体 `#[serde(rename_all = "snake_case")]`，事件枚举使用 `#[serde(tag = "type", rename_all = "snake_case")]`。
   - `seq` 在跨 JS 边界统一以十进制字符串表示（Rust `u64` 内部运算，Wire DTO / 前端用 `string` + `BigInt` 比较），毫秒时间为 `u64`（安全整数）。
2. **WASAPI 采集与时间轴**：
   - 专用线程 `CoInitializeEx(COINIT_MULTITHREADED)`（成功含 `S_FALSE` 配对 `CoUninitialize`），`AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK`。
   - 先判 `frames == 0`，非空包必须同线程配对 `ReleaseBuffer(frames)`；静音包按帧数填零不解引用缓冲区；队列满时也要释放系统缓冲并累计 `pending_gap`。
   - `WaitForMultipleObjects` 带 25ms 超时，读空后发合并 `heartbeat(now_100ns, through_seq)` 驱动 100ms 电平归零、600ms 尾静音封口与 3s 无信号提示。
   - 严禁自动回退到麦克风。
3. **VAD 与前导缓冲去重**：
   - 起声：连续 2 窗 `p >= 0.5`，第一窗起点记 `V`。
   - 尾静音：迟滞 `p < 0.35` 连续 19 窗（608ms）。
   - 连续发言：18s 后遇短停（4 窗）软切，20s（320,000 样本）硬切并立即续开新段，不重新等两窗。
   - 严格去重：`feed_from = max(span_start, V.saturating_sub(4800), closed_feed_end)`；每次只喂 `[fed_until, new_end)`，`closed_feed_end` 仅按已提交/已关闭流消费的真实音频末端推进。
4. **SQLite 持久化与快照一致**：
   - 单写线程（WAL + `foreign_keys=ON` + `synchronous=FULL`）+ 独立只读连接 + 进程独占写锁文件。
   - 6 表：`sessions`, `epochs`, `segments`, `revisions`, `timeline_events`, `artifacts`。
   - `edit_segment` 事务内幂等检查 `op_id` + 校验 `base_rev` 与 `expected_selection_seq`，冲突返回 `EditConflict`，手工版本永不被迟到精修覆盖。
   - `get_snapshot` 读取高水位 `H = last_seq`，只返回 `<= H` 的段落并按 `<= H` 还原 `selected_rev`，保证先订阅再拉快照的零漏零重语义。
   - 导出写同目录独占临时文件 → `sync_all` → 未确认不覆盖，确认后原子替换。
5. **桌面关闭优雅排空**：
   - `WindowEvent::CloseRequested` 立即 `prevent_close()`，异步执行 `shutdown_gracefully()`（停采 → 排空 → ASR `is_final` 末句 → SQLite 写入屏障）成功后销毁窗口；保存失败保留窗口并允许重试、另存或明确放弃。
6. **并行测试隔离规则**：
   - 各 Worker 执行 `cargo test` 时**必须**传入独立目标目录 `--target-dir target/<worker>`（避免共享 `target/.cargo-lock` 长时间阻塞）且使用 `--offline`（主协调已在 Wave 0 预热依赖缓存）。
   - 禁止运行 `cargo update`、`pnpm install`、`git add -A`、`git commit` 或修改非本人负责目录的文件。
