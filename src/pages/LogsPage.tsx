import { Copy, FolderOpen, RefreshCw, Search } from "lucide-react";
import type { ManagedPathTarget } from "@/api/types";
import { Button } from "@/components/ui/Button";
import { type LogLevelFilter, useLiveLogs } from "@/hooks/useLiveLogs";

const LEVEL_TABS: { value: LogLevelFilter; label: string }[] = [
  { value: "ALL", label: "全部" },
  { value: "INFO", label: "INFO" },
  { value: "WARN", label: "WARN" },
  { value: "ERROR", label: "ERROR" },
];

interface LogsPageProps {
  repoNames: string[];
  onOpenPath: (target: ManagedPathTarget) => void;
  onCopyText: (text: string, label: string) => void;
}

function levelBadgeClass(level: string): string {
  switch (level.toUpperCase()) {
    case "ERROR":
      return "bg-status-danger-bg text-status-danger border-status-danger-border";
    case "WARN":
      return "bg-status-warn-bg text-status-warn border-status-warn-border";
    default:
      return "bg-status-info-bg text-status-info border-status-info-border";
  }
}

export function LogsPage({ repoNames, onOpenPath, onCopyText }: LogsPageProps) {
  const {
    logs,
    filteredLogs,
    loading,
    refreshing,
    error,
    levelFilter,
    setLevelFilter,
    repoFilter,
    setRepoFilter,
    query,
    setQuery,
    refresh,
  } = useLiveLogs(repoNames);

  const handleCopyFiltered = () => {
    const text = filteredLogs
      .map((entry) => `[${entry.timestamp}] [${entry.level}] ${entry.target}: ${entry.message}`)
      .join("\n");
    onCopyText(text, "筛选后的运行日志");
  };

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <header className="flex flex-wrap items-center justify-between gap-4 border-b border-border bg-surface px-6 py-4">
        <div>
          <h1 className="text-[19px] font-semibold tracking-[-0.015em] text-ink">实时日志</h1>
          <p className="mt-0.5 text-[13px] text-ink-muted tabular-nums">
            内存近期缓冲共 {logs.length} 条，当前筛选显示 {filteredLogs.length}{" "}
            条（完整历史见外部滚动日志文件）
          </p>
        </div>

        <div className="flex items-center gap-2">
          <Button size="sm" variant="secondary" loading={refreshing} onClick={refresh}>
            <RefreshCw className={`h-3.5 w-3.5 ${refreshing ? "animate-spin" : ""}`} />
            <span>刷新</span>
          </Button>
          <Button
            size="sm"
            variant="secondary"
            disabled={filteredLogs.length === 0}
            onClick={handleCopyFiltered}
          >
            <Copy className="h-3.5 w-3.5" />
            <span>复制日志</span>
          </Button>
          <Button size="sm" variant="ghost" onClick={() => onOpenPath({ kind: "log_dir" })}>
            <FolderOpen className="h-3.5 w-3.5" />
            <span>日志目录</span>
          </Button>
        </div>
      </header>

      <div className="flex flex-wrap items-center gap-3 border-b border-border bg-surface-subtle px-6 py-2.5">
        <div
          role="tablist"
          aria-label="日志级别过滤"
          className="inline-flex rounded-lg border border-border bg-surface p-0.5"
        >
          {LEVEL_TABS.map((tab, idx) => {
            const active = levelFilter === tab.value;
            return (
              <button
                key={tab.value}
                type="button"
                role="tab"
                aria-selected={active}
                tabIndex={active ? 0 : -1}
                onClick={() => setLevelFilter(tab.value)}
                onKeyDown={(e) => {
                  if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
                    e.preventDefault();
                    const delta = e.key === "ArrowRight" ? 1 : -1;
                    const nextIdx = (idx + delta + LEVEL_TABS.length) % LEVEL_TABS.length;
                    const nextTab = LEVEL_TABS[nextIdx];
                    if (nextTab) setLevelFilter(nextTab.value);
                  }
                }}
                className={`rounded-md px-2.5 py-1 text-[12.5px] font-medium cursor-pointer transition-[background-color,color] duration-150 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent ${
                  active ? "bg-accent-soft text-accent-ink" : "text-ink-secondary hover:text-ink"
                }`}
              >
                {tab.label}
              </button>
            );
          })}
        </div>

        <select
          aria-label="按仓库筛选日志"
          value={repoFilter}
          onChange={(e) => setRepoFilter(e.target.value)}
          className="h-8 rounded-lg border border-border bg-surface px-2.5 text-[13px] text-ink focus:border-accent focus:outline-none"
        >
          <option value="ALL">全部仓库</option>
          {repoNames.map((name) => (
            <option key={name} value={name}>
              {name}
            </option>
          ))}
        </select>

        <div className="relative min-w-52 flex-1">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted" />
          <input
            type="text"
            aria-label="搜索日志关键词"
            value={query}
            placeholder="搜索日志关键词、分支或错误信息..."
            onChange={(e) => setQuery(e.target.value)}
            className="h-8 w-full rounded-lg border border-border bg-surface pr-3 pl-8 text-[13px] text-ink focus:border-accent focus:outline-none"
          />
        </div>
      </div>

      <div role="tabpanel" className="flex-1 overflow-y-auto px-6 py-4">
        {error ? (
          <div className="rounded-lg border border-status-danger-border bg-status-danger-bg px-4 py-3 text-[13px] text-status-danger">
            加载日志失败：{error}
          </div>
        ) : loading ? (
          <div className="flex h-40 items-center justify-center text-[13.5px] text-ink-muted">
            正在读取近期运行日志...
          </div>
        ) : filteredLogs.length === 0 ? (
          <div className="flex h-40 items-center justify-center text-[13.5px] text-ink-muted">
            当前筛选条件下暂无日志记录
          </div>
        ) : (
          <div className="overflow-hidden rounded-xl border border-border bg-surface">
            <div className="divide-y divide-border font-mono text-[12.5px]">
              {filteredLogs.map((entry) => (
                <div
                  key={entry.uid}
                  className="flex items-start gap-3 px-4 py-2.5 hover:bg-surface-subtle"
                >
                  <span className="shrink-0 text-ink-muted tabular-nums select-text">
                    {entry.timestamp}
                  </span>
                  <span
                    className={`shrink-0 rounded border px-1.5 py-0 text-[11px] font-semibold leading-5 ${levelBadgeClass(entry.level)}`}
                  >
                    {entry.level}
                  </span>
                  <span className="min-w-0 flex-1 break-words text-ink select-text">
                    {entry.message}
                  </span>
                </div>
              ))}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
