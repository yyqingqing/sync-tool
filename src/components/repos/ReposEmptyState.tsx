import { AlertCircle, FolderGit2, Plus, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/Button";

interface ReposEmptyStateProps {
  hasConfig: boolean;
  initError: string | null;
  onRetryInit: () => void;
  onAddRepo: () => void;
}

export function ReposEmptyState({
  hasConfig,
  initError,
  onRetryInit,
  onAddRepo,
}: ReposEmptyStateProps) {
  if (!hasConfig) {
    return (
      <div className="mx-auto mt-10 max-w-lg rounded-xl border border-status-danger-border bg-status-danger-bg p-6 text-center text-status-danger">
        <AlertCircle className="mx-auto h-7 w-7" />
        <h2 className="mt-3 text-[16px] font-semibold">无法加载后台同步引擎配置</h2>
        <p className="mt-1.5 text-[13px] opacity-90">{initError ?? "初始化连接失败"}</p>
        <div className="mt-4 flex justify-center">
          <Button variant="secondary" size="sm" onClick={onRetryInit}>
            <RefreshCw className="h-3.5 w-3.5" />
            <span>重试加载</span>
          </Button>
        </div>
      </div>
    );
  }

  return (
    <div className="mx-auto mt-10 max-w-xl rounded-xl border border-border bg-surface p-8 text-center">
      <div className="mx-auto flex h-12 w-12 items-center justify-center rounded-xl bg-accent-soft text-accent">
        <FolderGit2 className="h-6 w-6" />
      </div>
      <h2 className="mt-4 text-[17px] font-semibold text-ink">还没有受管 Git 仓库</h2>
      <p className="mt-1.5 text-[13.5px] leading-relaxed text-ink-secondary">
        添加任意本地笔记库、文档库或代码仓库后，sync-tool
        会在后台独立监听并保持纯线性提交历史，关闭本窗口后仍驻留系统托盘。
      </p>
      <div className="mt-5 flex justify-center">
        <Button variant="primary" onClick={onAddRepo}>
          <Plus className="h-4 w-4" />
          <span>添加第一个仓库</span>
        </Button>
      </div>
      <div className="mt-6 grid grid-cols-3 gap-3 border-t border-border pt-5 text-left text-[12.5px] text-ink-muted">
        <div>
          <div className="font-medium text-ink">选择本地目录</div>
          <p className="mt-0.5">自动探测 Git 分支、远端与提交身份</p>
        </div>
        <div>
          <div className="font-medium text-ink">指定线性策略</div>
          <p className="mt-0.5">停笔打包、定点打卡或只拉推不代提交</p>
        </div>
        <div>
          <div className="font-medium text-ink">轻量常驻托盘</div>
          <p className="mt-0.5">锁屏与关机自动收尾，冲突绝不丢字</p>
        </div>
      </div>
    </div>
  );
}
