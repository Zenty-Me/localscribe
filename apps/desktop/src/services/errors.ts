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
