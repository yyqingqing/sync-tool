import {
  AlertTriangle,
  CheckCircle2,
  Clock,
  CloudOff,
  GitBranch,
  PauseCircle,
  RefreshCw,
  ShieldAlert,
  Wrench,
} from "lucide-react";
import type { ReactNode } from "react";
import type { RepoStatusKind } from "@/api/types";

interface StatusMeta {
  label: string;
  toneClass: string;
  icon: ReactNode;
}

export function isAttentionStatus(status: RepoStatusKind): boolean {
  return (
    status === "conflict" ||
    status === "fuse_tripped" ||
    status === "not_ready" ||
    status === "error"
  );
}

/** Extract `conflict/...` backup branch name from status detail if present. */
export function extractConflictBranch(detail: string): string | null {
  const match = detail.match(/conflict\/[A-Za-z0-9._/-]+/);
  return match ? match[0] : null;
}

function getStatusMeta(status: RepoStatusKind): StatusMeta {
  switch (status) {
    case "synced":
      return {
        label: "已同步",
        toneClass: "bg-status-ok-bg text-status-ok border-status-ok-border",
        icon: <CheckCircle2 className="h-3.5 w-3.5" />,
      };
    case "dirty":
      return {
        label: "有未提交改动",
        toneClass: "bg-status-warn-bg text-status-warn border-status-warn-border",
        icon: <Clock className="h-3.5 w-3.5" />,
      };
    case "syncing":
      return {
        label: "同步中",
        toneClass: "bg-status-info-bg text-status-info border-status-info-border",
        icon: <RefreshCw className="h-3.5 w-3.5 animate-spin" />,
      };
    case "offline_pending":
      return {
        label: "离线待补推",
        toneClass: "bg-status-warn-bg text-status-warn border-status-warn-border",
        icon: <CloudOff className="h-3.5 w-3.5" />,
      };
    case "conflict":
      return {
        label: "存在冲突",
        toneClass: "bg-status-danger-bg text-status-danger border-status-danger-border",
        icon: <GitBranch className="h-3.5 w-3.5" />,
      };
    case "fuse_tripped":
      return {
        label: "安全熔断暂停",
        toneClass: "bg-status-danger-bg text-status-danger border-status-danger-border",
        icon: <ShieldAlert className="h-3.5 w-3.5" />,
      };
    case "not_ready":
      return {
        label: "未就绪",
        toneClass: "bg-status-danger-bg text-status-danger border-status-danger-border",
        icon: <Wrench className="h-3.5 w-3.5" />,
      };
    case "paused":
      return {
        label: "已暂停",
        toneClass: "bg-status-muted-bg text-status-muted border-status-muted-border",
        icon: <PauseCircle className="h-3.5 w-3.5" />,
      };
    case "error":
      return {
        label: "同步异常",
        toneClass: "bg-status-danger-bg text-status-danger border-status-danger-border",
        icon: <AlertTriangle className="h-3.5 w-3.5" />,
      };
  }
}

interface StatusBadgeProps {
  status: RepoStatusKind;
}

export function StatusBadge({ status }: StatusBadgeProps) {
  const meta = getStatusMeta(status);
  return (
    <span
      className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[12.5px] font-medium leading-5 ${meta.toneClass}`}
    >
      {meta.icon}
      <span>{meta.label}</span>
    </span>
  );
}
