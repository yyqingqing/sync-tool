import type { ApiError } from "./types";

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

/** Narrow an unknown Tauri invoke rejection into the structured `ApiError` contract. */
export function parseApiError(error: unknown): ApiError {
  if (isRecord(error) && typeof error.code === "string" && typeof error.message === "string") {
    return { code: error.code, message: error.message };
  }
  if (error instanceof Error) {
    return { code: "CLIENT_ERROR", message: error.message };
  }
  if (typeof error === "string" && error.trim().length > 0) {
    return { code: "UNKNOWN_ERROR", message: error };
  }
  return { code: "UNKNOWN_ERROR", message: "操作执行失败，请查看实时日志获取详情" };
}

export function formatApiError(error: unknown): string {
  return parseApiError(error).message;
}
