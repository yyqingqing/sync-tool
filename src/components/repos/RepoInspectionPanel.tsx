import { AlertCircle, CheckCircle2, Loader2 } from "lucide-react";
import type { CommitStrategy, RepoInspection } from "@/api/types";

interface RepoInspectionPanelProps {
  inspecting: boolean;
  inspection: RepoInspection | null;
  inspectError: string | null;
  strategy: CommitStrategy;
  expectedRemote: string;
  expectedBranch: string;
}

export function RepoInspectionPanel({
  inspecting,
  inspection,
  inspectError,
  strategy,
  expectedRemote,
  expectedBranch,
}: RepoInspectionPanelProps) {
  if (inspecting) {
    return (
      <div className="flex items-center gap-2 rounded-lg bg-surface-subtle px-3 py-2 text-[13px] text-ink-secondary">
        <Loader2 className="h-4 w-4 animate-spin text-accent" />
        <span>正在探测目录的 Git 状态、远端与提交身份...</span>
      </div>
    );
  }

  if (inspectError) {
    return (
      <div className="flex items-start gap-2 rounded-lg border border-status-danger-border bg-status-danger-bg px-3 py-2 text-[13px] text-status-danger">
        <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
        <span>目录探测失败：{inspectError}</span>
      </div>
    );
  }

  if (!inspection) return null;

  const requireIdentity = strategy !== "assist";
  const identityMissing =
    requireIdentity && (!inspection.has_user_name || !inspection.has_user_email);

  if (!inspection.path_exists) {
    return (
      <div className="flex items-start gap-2 rounded-lg border border-status-danger-border bg-status-danger-bg px-3 py-2 text-[13px] text-status-danger">
        <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
        <span>所选路径不存在，请检查目录是否输入正确。</span>
      </div>
    );
  }

  if (!inspection.is_git_repo) {
    return (
      <div className="flex items-start gap-2 rounded-lg border border-status-warn-border bg-status-warn-bg px-3 py-2 text-[13px] text-status-warn">
        <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
        <span>该目录还不是有效的 Git 仓库（请先执行 git init 并关联 remote）。</span>
      </div>
    );
  }

  const trimmedRemote = expectedRemote.trim();
  const trimmedBranch = expectedBranch.trim();
  const warnings: string[] = [];
  if (inspection.detached_head || !inspection.current_branch) {
    warnings.push("当前处于游离 HEAD（detached HEAD），请先切回正式分支");
  } else if (trimmedBranch && inspection.current_branch !== trimmedBranch) {
    warnings.push(
      `当前检出分支为 ${inspection.current_branch}，与目标分支 ${trimmedBranch} 不符（保存后将被安全跳过）`,
    );
  }
  if (inspection.remotes.length === 0) {
    warnings.push("未检测到任何 Git remote，请先执行 git remote add origin <URL>");
  } else if (trimmedRemote && !inspection.remotes.includes(trimmedRemote)) {
    warnings.push(
      `未找到配置的远端 ${trimmedRemote}（当前远端：${inspection.remotes.join(", ")}）`,
    );
  }
  if (identityMissing) {
    warnings.push("未检测到完整 user.name / user.email，自动提交前需配置 git config");
  }

  return (
    <div
      className={`space-y-1.5 rounded-lg border px-3 py-2.5 text-[13px] ${
        warnings.length > 0
          ? "border-status-warn-border bg-status-warn-bg text-status-warn"
          : "border-status-ok-border bg-status-ok-bg text-status-ok"
      }`}
    >
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 font-medium">
        <span className="inline-flex items-center gap-1.5">
          {warnings.length > 0 ? (
            <AlertCircle className="h-4 w-4 shrink-0" />
          ) : (
            <CheckCircle2 className="h-4 w-4 shrink-0" />
          )}
          <span>{warnings.length > 0 ? "已识别 Git 仓库，但有以下待补项" : "Git 环境就绪"}</span>
        </span>
        {inspection.current_branch ? (
          <span className="font-mono text-[12.5px] opacity-90">
            分支: {inspection.current_branch}
          </span>
        ) : null}
        {inspection.remotes.length > 0 ? (
          <span className="font-mono text-[12.5px] opacity-90">
            远端: {inspection.remotes.join(", ")}
          </span>
        ) : null}
      </div>
      {warnings.map((item) => (
        <p key={item} className="pl-5.5 text-[12.5px] leading-snug">
          {item}
        </p>
      ))}
    </div>
  );
}
