import { ExternalLink } from "lucide-react";
import type { ManagedPathTarget, RuntimeInfo } from "@/api/types";
import { Button } from "@/components/ui/Button";

interface RuntimePathsSectionProps {
  runtimeInfo: RuntimeInfo;
  onOpenPath: (target: ManagedPathTarget) => void;
}

export function RuntimePathsSection({ runtimeInfo, onOpenPath }: RuntimePathsSectionProps) {
  return (
    <section className="rounded-xl border border-border bg-surface p-5">
      <h2 className="text-[15.5px] font-semibold text-ink">外部配置与运行目录</h2>
      <p className="mt-1 text-[13px] text-ink-muted">
        配置、跨重启状态账本与每日滚动日志均保存在受管仓库外部，绝不污染任何仓库历史。
      </p>
      <dl className="mt-3 space-y-2 text-[13px]">
        <div className="flex items-center justify-between gap-4">
          <dt className="shrink-0 text-ink-muted">配置文件</dt>
          <dd
            title={runtimeInfo.config_path}
            className="truncate font-mono text-[12.5px] text-ink select-text"
          >
            {runtimeInfo.config_path}
          </dd>
        </div>
        <div className="flex items-center justify-between gap-4">
          <dt className="shrink-0 text-ink-muted">状态账本</dt>
          <dd
            title={runtimeInfo.state_path}
            className="truncate font-mono text-[12.5px] text-ink select-text"
          >
            {runtimeInfo.state_path}
          </dd>
        </div>
        <div className="flex items-center justify-between gap-4">
          <dt className="shrink-0 text-ink-muted">日志目录</dt>
          <dd
            title={runtimeInfo.log_dir}
            className="truncate font-mono text-[12.5px] text-ink select-text"
          >
            {runtimeInfo.log_dir}
          </dd>
        </div>
      </dl>
      <div className="mt-4 flex flex-wrap gap-2">
        <Button size="sm" variant="secondary" onClick={() => onOpenPath({ kind: "config_file" })}>
          <ExternalLink className="h-3.5 w-3.5" />
          <span>打开 config.toml</span>
        </Button>
        <Button size="sm" variant="secondary" onClick={() => onOpenPath({ kind: "config_dir" })}>
          <ExternalLink className="h-3.5 w-3.5" />
          <span>打开配置目录</span>
        </Button>
        <Button size="sm" variant="secondary" onClick={() => onOpenPath({ kind: "log_dir" })}>
          <ExternalLink className="h-3.5 w-3.5" />
          <span>打开日志目录</span>
        </Button>
      </div>
    </section>
  );
}
