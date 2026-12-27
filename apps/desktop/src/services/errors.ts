import type { AppError, ErrorCode, Stage } from "@/types/protocol";

export function isAppError(value: unknown): value is AppError {
  if (typeof value !== "object" || value === null) return false;
  const v = value as Record<string, unknown>;
  return (
    typeof v.code === "string" &&
    typeof v.stage === "string" &&
    typeof v.message === "string"
  );
}

export function toAppError(error: unknown): AppError {
  if (isAppError(error)) return error;
  return {
    code: "internal",
    stage: "ipc",
    message: error instanceof Error ? error.message : String(error),
    retryable: false,
    native_code: null,
  };
}

export function makeAppError(
  code: ErrorCode,
  stage: Stage,
  message: string,
  retryable = false,
): AppError {
  return { code, stage, message, retryable, native_code: null };
}

export function formatError(error: AppError): string {
  return `${error.message} [${error.code}]`;
}

export type ErrorSummaryKind = "network" | "auth" | "rate_limit" | "other";

export interface ErrorSummary {
  title: string;
  detail: string;
  kind: ErrorSummaryKind;
}

const ERROR_TITLES: Partial<Record<ErrorCode, string>> = {
  timeout: "请求超时，请检查网络后重试",
  storage_io_failed: "磁盘写入失败，请检查可用空间与目录权限",
  storage_locked: "转写存储被占用，请稍后重试",
  storage_corrupt: "本地转写数据损坏，无法继续读写",
  export_failed: "文件写入失败，请关闭占用文件的程序或换个位置保存",
  model_download_failed: "模型下载失败，请检查网络或切换下载来源",
  model_hash_mismatch: "模型文件校验失败，请重新下载",
  model_missing: "尚未安装可用的语音模型，请先下载或导入",
  runtime_missing: "识别运行库不可用，请到诊断页修复",
  runtime_load_failed: "识别运行库加载失败，请到诊断页修复",
  asr_init_failed: "语音识别模型启动失败，请到诊断页检查",
};

export function summarizeError(error: AppError): ErrorSummary {
  const detail = formatError(error);
  const raw = `${error.message} ${error.code}`.toLowerCase();
  if (/429|rate.?limit|too many requests|quota/.test(raw)) {
    return { title: "请求过于频繁，请稍后重试", detail, kind: "rate_limit" };
  }
  if (/401|403|unauthorized|forbidden|invalid.?api.?key|api key|auth/.test(raw)) {
    return { title: "模型鉴权失败，请检查密钥与权限", detail, kind: "auth" };
  }
  if (
    error.code === "timeout" ||
    /timeout|timed out|network|failed to fetch|econn|enotfound|dns|连接失败|无法连接/.test(raw)
  ) {
    return { title: "未能连接模型，请检查网络后重试", detail, kind: "network" };
  }
  const mapped = ERROR_TITLES[error.code];
  if (mapped) {
    return {
      title: mapped,
      detail,
      kind: error.code === "model_download_failed" ? "network" : "other",
    };
  }
  if (/[\u4e00-\u9fff]/.test(error.message)) {
    return { title: error.message, detail, kind: "other" };
  }
  return { title: "操作失败，请稍后重试", detail, kind: "other" };
}
