import type { RepoConfig } from "@/api/types";

export const HH_MM_PATTERN = /^([01]\d|2[0-3]):([0-5]\d)$/;

export interface ExistingRepoRef {
  name: string;
  path: string;
}

export function createDefaultRepoForm(): RepoConfig {
  return {
    name: "",
    path: "",
    remote: "origin",
    branch: "main",
    strategy: "session",
    idle_commit_minutes: 25,
    max_session_minutes: 120,
    schedule_times: ["12:00", "23:00"],
    remind_dirty_minutes: 60,
    conflict_strategy: "backup_branch",
    commit_message_template: null,
  };
}

export function inferFolderName(path: string): string {
  const normalized = path.replace(/[\\/]+$/, "");
  const parts = normalized.split(/[\\/]/);
  return parts[parts.length - 1] ?? "";
}

export function normalizeRepoPathKey(rawPath: string): string {
  const unified = rawPath.trim().replace(/\//g, "\\");
  const stripped = unified.startsWith("\\\\?\\") ? unified.slice(4) : unified;
  const trimmed = stripped.replace(/\\+$/, "");
  return (trimmed || stripped).toLowerCase();
}

export function normalizeScheduleSlot(raw: string): string | null {
  const match = raw.trim().match(/^(\d{1,2}):(\d{1,2})$/);
  if (!match) return null;
  const hour = Number(match[1]);
  const minute = Number(match[2]);
  if (!Number.isInteger(hour) || !Number.isInteger(minute) || hour > 23 || minute > 59) {
    return null;
  }
  return `${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}`;
}

export function normalizeScheduleSlots(slots: string[]): string[] {
  const unique = new Set<string>();
  for (const raw of slots) {
    const normalized = normalizeScheduleSlot(raw);
    if (normalized) {
      unique.add(normalized);
    }
  }
  return Array.from(unique).sort();
}

function hasControlChars(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return true;
  }
  return false;
}

function validateGitRefName(label: string, value: string): string | null {
  if (!value) return `请填写${label}`;
  if (value.startsWith("-")) return `${label}不能以 '-' 开头`;
  if (
    hasControlChars(value) ||
    /\s|[+:~^?*[\]\\]/.test(value) ||
    value === "@" ||
    value.startsWith(".") ||
    value.endsWith(".") ||
    value.startsWith("/") ||
    value.endsWith("/") ||
    value.endsWith(".lock") ||
    value.includes("..") ||
    value.includes("//") ||
    value.includes("@{")
  ) {
    return `${label}包含非法 Git 名称字符`;
  }
  return null;
}

function isAbsolutePath(rawPath: string): boolean {
  return /^[a-zA-Z]:[\\/]/.test(rawPath) || rawPath.startsWith("/");
}

/** Ensure hidden inactive-strategy numeric fields always serialize as valid positive integers. */
export function sanitizeInactiveStrategyFields(
  form: RepoConfig,
  fallback?: RepoConfig | null,
): RepoConfig {
  const defaults = createDefaultRepoForm();
  const safeOr = (val: number, min: number, max: number, fb: number): number =>
    Number.isSafeInteger(val) && val >= min && val <= max ? val : fb;

  const idleFallback = safeOr(
    fallback?.idle_commit_minutes ?? defaults.idle_commit_minutes,
    1,
    1440,
    defaults.idle_commit_minutes,
  );
  const maxFallback = safeOr(
    fallback?.max_session_minutes ?? defaults.max_session_minutes,
    idleFallback,
    10080,
    Math.max(defaults.max_session_minutes, idleFallback),
  );
  const remindFallback = safeOr(
    fallback?.remind_dirty_minutes ?? defaults.remind_dirty_minutes,
    1,
    10080,
    defaults.remind_dirty_minutes,
  );

  const normalizedIdle =
    form.strategy === "session"
      ? form.idle_commit_minutes
      : safeOr(form.idle_commit_minutes, 1, 1440, idleFallback);
  const normalizedMax =
    form.strategy === "session"
      ? form.max_session_minutes
      : Math.max(normalizedIdle, safeOr(form.max_session_minutes, 1, 10080, maxFallback));
  const normalizedRemind =
    form.strategy === "assist"
      ? form.remind_dirty_minutes
      : safeOr(form.remind_dirty_minutes, 1, 10080, remindFallback);

  return {
    ...form,
    idle_commit_minutes: normalizedIdle,
    max_session_minutes: normalizedMax,
    remind_dirty_minutes: normalizedRemind,
    schedule_times: normalizeScheduleSlots(form.schedule_times),
  };
}

export function validateRepoForm(
  form: RepoConfig,
  existingRepos: ExistingRepoRef[],
  originalName?: string,
): string | null {
  const name = form.name.trim();
  if (!name) return "请填写仓库显示名称";
  if (hasControlChars(name)) return "仓库名称不能包含控制字符";
  if (existingRepos.some((item) => item.name === name && item.name !== originalName)) {
    return `已存在名为“${name}”的受管仓库，请更换名称`;
  }

  const trimmedPath = form.path.trim();
  if (!trimmedPath) return "请选择或输入本地仓库目录路径";
  if (hasControlChars(trimmedPath)) return "仓库路径不能包含控制字符";
  if (!isAbsolutePath(trimmedPath)) return "仓库路径必须为完整的绝对路径（如 D:\\Notes\\vault）";

  const pathKey = normalizeRepoPathKey(trimmedPath);
  const dupPathRepo = existingRepos.find(
    (item) => item.name !== originalName && normalizeRepoPathKey(item.path) === pathKey,
  );
  if (dupPathRepo) {
    return `该目录已被仓库“${dupPathRepo.name}”托管，同一目录请勿重复添加`;
  }

  const remoteErr = validateGitRefName("远端名称", form.remote.trim());
  if (remoteErr) return remoteErr;
  const branchErr = validateGitRefName("目标分支", form.branch.trim());
  if (branchErr) return branchErr;

  if (form.strategy === "session") {
    if (
      !Number.isSafeInteger(form.idle_commit_minutes) ||
      form.idle_commit_minutes < 1 ||
      form.idle_commit_minutes > 1440
    ) {
      return "停笔静默分钟数必须为 1 ~ 1440 之间的整数";
    }
    if (
      !Number.isSafeInteger(form.max_session_minutes) ||
      form.max_session_minutes < 1 ||
      form.max_session_minutes > 10080
    ) {
      return "最长会话上限必须为 1 ~ 10080 之间的整数";
    }
    if (form.max_session_minutes < form.idle_commit_minutes) {
      return "最长会话上限不能小于停笔静默时长";
    }
  }
  if (form.strategy === "scheduled") {
    if (form.schedule_times.length === 0) {
      return "定点打卡策略至少需要配置一个 HH:MM 时刻";
    }
    if (form.schedule_times.some((slot) => normalizeScheduleSlot(slot) === null)) {
      return "存在格式无效的定时打卡时刻，请修正为 24 小时制 HH:MM";
    }
  }
  if (
    form.strategy === "assist" &&
    (!Number.isSafeInteger(form.remind_dirty_minutes) ||
      form.remind_dirty_minutes < 1 ||
      form.remind_dirty_minutes > 10080)
  ) {
    return "未提交提醒阈值必须为 1 ~ 10080 之间的整数";
  }
  return null;
}
