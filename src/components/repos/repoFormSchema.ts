import type { RepoConfig } from "@/api/types";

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

export function validateRepoForm(
  form: RepoConfig,
  existingNames: string[],
  originalName?: string,
): string | null {
  const name = form.name.trim();
  if (!name) return "请填写仓库显示名称";
  if (existingNames.some((n) => n === name && n !== originalName)) {
    return `已存在名为“${name}”的受管仓库，请更换名称`;
  }
  if (!form.path.trim()) return "请选择或输入本地仓库目录路径";
  if (!form.remote.trim() || !form.branch.trim()) return "请填写远端名称与目标分支";
  if (form.strategy === "session") {
    if (!Number.isInteger(form.idle_commit_minutes) || form.idle_commit_minutes < 1) {
      return "停笔静默分钟数必须为大于 0 的整数";
    }
    if (!Number.isInteger(form.max_session_minutes) || form.max_session_minutes < 1) {
      return "最长会话上限必须为大于 0 的整数";
    }
    if (form.max_session_minutes < form.idle_commit_minutes) {
      return "最长会话上限不能小于停笔静默时长";
    }
  }
  if (form.strategy === "scheduled" && form.schedule_times.length === 0) {
    return "定点打卡策略至少需要配置一个 HH:MM 时刻";
  }
  if (
    form.strategy === "assist" &&
    (!Number.isInteger(form.remind_dirty_minutes) || form.remind_dirty_minutes < 1)
  ) {
    return "未提交提醒阈值必须为大于 0 的整数";
  }
  return null;
}
