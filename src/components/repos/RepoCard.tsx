import { Copy, FolderOpen, GitBranch, Pause, Pencil, Play, RefreshCw, Trash2 } from "lucide-react";
import type { RepoStatusSnapshot } from "@/api/types";
import { Button } from "@/components/ui/Button";
import { extractConflictBranch, isAttentionStatus, StatusBadge } from "./StatusBadge";

interface RepoCardProps {
  snapshot: RepoStatusSnapshot;
  busyKeys: ReadonlySet<string>;
  onSync: (name: string) => void;
  onTogglePause: (name: string, nextPaused: boolean) => void;
  onOpenFolder: (name: string) => void;
  onEdit: (name: string) => void;
  onDelete: (name: string) => void;
  onCopyText: (text: string, label: string) => void;
}

export function RepoCard({
  snapshot,
  busyKeys,
  onSync,
  onTogglePause,
  onOpenFolder,
  onEdit,
  onDelete,
  onCopyText,
}: RepoCardProps) {
  const needsAttention = isAttentionStatus(snapshot.status);
  const conflictBranch =
    snapshot.status === "conflict" ? extractConflictBranch(snapshot.detail) : null;
  const isSyncing = snapshot.status === "syncing" || busyKeys.has(`sync:${snapshot.name}`);
  const isTogglingPause = busyKeys.has(`pause:${snapshot.name}`);

  return (
    <article
      className={`rounded-xl border bg-surface transition-[border-color] duration-150 ${
        needsAttention ? "border-status-danger-border" : "border-border"
      }`}
    >
      <div className="p-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0 flex-1 space-y-1">
            <div className="flex flex-wrap items-center gap-2.5">
              <h3 className="text-[15.5px] font-semibold text-ink">{snapshot.name}</h3>
              <StatusBadge status={snapshot.status} />
              <span className="text-[13px] text-ink-muted">{snapshot.strategy_label}</span>
            </div>

            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[13px] text-ink-secondary">
              <span className="inline-flex items-center gap-1 font-mono text-[12.5px] select-text">
                <GitBranch className="h-3.5 w-3.5 text-ink-muted" />
                {snapshot.remote}/{snapshot.branch}
              </span>
              <span className="text-border-strong">·</span>
              <span
                title={snapshot.path}
                className="truncate font-mono text-[12.5px] text-ink-muted select-text"
              >
                {snapshot.path}
              </span>
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            <Button
              size="sm"
              variant="secondary"
              loading={isSyncing}
              onClick={() => onSync(snapshot.name)}
              title="立即同步此仓库"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${isSyncing ? "animate-spin" : ""}`} />
              <span>立即同步</span>
            </Button>

            <Button
              size="sm"
              variant="ghost"
              loading={isTogglingPause}
              onClick={() => onTogglePause(snapshot.name, !snapshot.paused)}
              title={snapshot.paused ? "恢复自动同步" : "暂停自动同步"}
            >
              {snapshot.paused ? (
                <Play className="h-3.5 w-3.5" />
              ) : (
                <Pause className="h-3.5 w-3.5" />
              )}
              <span>{snapshot.paused ? "恢复" : "暂停"}</span>
            </Button>

            <Button
              size="sm"
              variant="ghost"
              onClick={() => onOpenFolder(snapshot.name)}
              title="在资源管理器中打开目录"
              aria-label={`打开仓库 ${snapshot.name} 目录`}
            >
              <FolderOpen className="h-3.5 w-3.5" />
            </Button>

            <Button
              size="sm"
              variant="ghost"
              onClick={() => onEdit(snapshot.name)}
              title="编辑仓库策略与配置"
              aria-label={`编辑仓库 ${snapshot.name}`}
            >
              <Pencil className="h-3.5 w-3.5" />
            </Button>

            <Button
              size="sm"
              variant="ghost"
              onClick={() => onDelete(snapshot.name)}
              title="移出托管（不删除本地文件）"
              aria-label={`移出托管 ${snapshot.name}`}
              className="hover:text-status-danger"
            >
              <Trash2 className="h-3.5 w-3.5" />
            </Button>
          </div>
        </div>

        <div className="mt-3 flex flex-wrap items-center justify-between gap-2 border-t border-border pt-2.5 text-[13px]">
          <p className="min-w-0 flex-1 break-words text-ink-secondary select-text">
            {snapshot.detail}
          </p>
          <span className="shrink-0 text-[12.5px] text-ink-muted tabular-nums">
            {snapshot.last_sync_at ? `上次同步 ${snapshot.last_sync_at}` : "尚未完成首次同步"}
          </span>
        </div>
      </div>

      {needsAttention ? (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-b-xl border-t border-status-danger-border bg-status-danger-bg px-4 py-2.5 text-[13px] text-status-danger">
          <span className="min-w-0 flex-1 leading-snug">
            {snapshot.status === "conflict"
              ? "工作区已自动还原保持干净，本地改动未丢失。处理完合并后点击右侧重试即可恢复。"
              : snapshot.status === "fuse_tripped"
                ? "检测到单文件过大或批量删除，已暂停自动提交以防误推。确认安全后点击重试即可恢复。"
                : snapshot.status === "not_ready"
                  ? "仓库前置条件未满足，请按上方提示修复 Git 配置、分支或远端后重试。"
                  : "同步遇到错误，可查看实时日志排查原因后点击重试。"}
          </span>
          <div className="flex shrink-0 items-center gap-2">
            {conflictBranch ? (
              <Button
                size="sm"
                variant="secondary"
                onClick={() => onCopyText(conflictBranch, "冲突备份分支名")}
              >
                <Copy className="h-3.5 w-3.5" />
                <span>复制分支名</span>
              </Button>
            ) : null}
            <Button
              size="sm"
              variant="danger"
              loading={isSyncing}
              onClick={() => onSync(snapshot.name)}
            >
              <RefreshCw className={`h-3.5 w-3.5 ${isSyncing ? "animate-spin" : ""}`} />
              <span>重试恢复</span>
            </Button>
          </div>
        </div>
      ) : null}
    </article>
  );
}
