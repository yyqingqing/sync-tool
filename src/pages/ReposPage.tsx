import { FolderGit2, Pause, Play, Plus, RefreshCw, RotateCcw } from "lucide-react";
import { useMemo, useState } from "react";
import type {
  AppConfig,
  ManagedPathTarget,
  RepoConfig,
  RepoInspection,
  RepoStatusSnapshot,
} from "@/api/types";
import { RepoCard } from "@/components/repos/RepoCard";
import { RepoFormModal } from "@/components/repos/RepoFormModal";
import { isAttentionStatus } from "@/components/repos/StatusBadge";
import { Button } from "@/components/ui/Button";
import { Modal } from "@/components/ui/Modal";

interface ReposPageProps {
  snapshots: RepoStatusSnapshot[];
  config: AppConfig | null;
  loading: boolean;
  busyKeys: ReadonlySet<string>;
  onSyncAll: () => void;
  onSyncRepo: (name: string) => void;
  onTogglePauseAll: (nextPaused: boolean) => void;
  onTogglePauseRepo: (name: string, nextPaused: boolean) => void;
  onReloadFromDisk: () => void;
  onOpenPath: (target: ManagedPathTarget) => void;
  onPickDirectory: () => Promise<string | null>;
  onInspectPath: (path: string) => Promise<RepoInspection>;
  onUpsertRepo: (repo: RepoConfig, originalName?: string) => Promise<boolean>;
  onRemoveRepo: (name: string) => Promise<boolean>;
  onCopyText: (text: string, label: string) => void;
}

export function ReposPage({
  snapshots,
  config,
  loading,
  busyKeys,
  onSyncAll,
  onSyncRepo,
  onTogglePauseAll,
  onTogglePauseRepo,
  onReloadFromDisk,
  onOpenPath,
  onPickDirectory,
  onInspectPath,
  onUpsertRepo,
  onRemoveRepo,
  onCopyText,
}: ReposPageProps) {
  const [modalOpen, setModalOpen] = useState(false);
  const [editingRepo, setEditingRepo] = useState<RepoConfig | null>(null);
  const [deletingName, setDeletingName] = useState<string | null>(null);

  const stats = useMemo(() => {
    const total = snapshots.length;
    const synced = snapshots.filter((s) => s.status === "synced").length;
    const attention = snapshots.filter((s) => isAttentionStatus(s.status)).length;
    const allPaused = total > 0 && snapshots.every((s) => s.paused);
    return { total, synced, attention, allPaused };
  }, [snapshots]);

  const existingNames = useMemo(() => (config?.repos ?? []).map((r) => r.name), [config]);

  const openAddModal = () => {
    setEditingRepo(null);
    setModalOpen(true);
  };

  const openEditModal = (name: string) => {
    const found = config?.repos.find((r) => r.name === name) ?? null;
    if (!found) return;
    setEditingRepo(found);
    setModalOpen(true);
  };

  const confirmDelete = async () => {
    if (!deletingName) return;
    const ok = await onRemoveRepo(deletingName);
    if (ok) setDeletingName(null);
  };

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <header className="flex flex-wrap items-center justify-between gap-4 border-b border-border bg-surface px-6 py-4">
        <div>
          <h1 className="text-[19px] font-semibold tracking-[-0.015em] text-ink">仓库总览</h1>
          <p className="mt-0.5 text-[13px] text-ink-muted tabular-nums">
            共 {stats.total} 个受管仓库 · {stats.synced} 已同步
            {stats.attention > 0 ? (
              <span className="ml-1 font-medium text-status-danger">
                · {stats.attention} 个需要关注
              </span>
            ) : null}
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="secondary"
            size="sm"
            disabled={stats.total === 0}
            loading={busyKeys.has("sync-all")}
            onClick={onSyncAll}
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${busyKeys.has("sync-all") ? "animate-spin" : ""}`}
            />
            <span>全部立即同步</span>
          </Button>

          <Button
            variant="secondary"
            size="sm"
            disabled={stats.total === 0}
            loading={busyKeys.has("pause-all")}
            onClick={() => onTogglePauseAll(!stats.allPaused)}
          >
            {stats.allPaused ? <Play className="h-3.5 w-3.5" /> : <Pause className="h-3.5 w-3.5" />}
            <span>{stats.allPaused ? "恢复全部" : "暂停全部"}</span>
          </Button>

          <Button
            variant="ghost"
            size="sm"
            loading={busyKeys.has("reload-config")}
            onClick={onReloadFromDisk}
            title="从磁盘重新读取 config.toml 并热重载"
          >
            <RotateCcw className="h-3.5 w-3.5" />
            <span>重载配置</span>
          </Button>

          <Button variant="primary" size="sm" onClick={openAddModal}>
            <Plus className="h-4 w-4" />
            <span>添加仓库</span>
          </Button>
        </div>
      </header>

      <div className="flex-1 overflow-y-auto px-6 py-5">
        {loading ? (
          <div className="flex h-48 items-center justify-center text-[13.5px] text-ink-muted">
            正在读取同步引擎状态...
          </div>
        ) : snapshots.length === 0 ? (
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
              <Button variant="primary" onClick={openAddModal}>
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
        ) : (
          <div className="mx-auto max-w-5xl space-y-3">
            {snapshots.map((snap) => (
              <RepoCard
                key={snap.name}
                snapshot={snap}
                busyKeys={busyKeys}
                onSync={onSyncRepo}
                onTogglePause={onTogglePauseRepo}
                onOpenFolder={(name) => onOpenPath({ kind: "repo_dir", name })}
                onEdit={openEditModal}
                onDelete={(name) => setDeletingName(name)}
                onCopyText={onCopyText}
              />
            ))}
          </div>
        )}
      </div>

      <RepoFormModal
        open={modalOpen}
        editingRepo={editingRepo}
        existingNames={existingNames}
        onClose={() => setModalOpen(false)}
        onPickDirectory={onPickDirectory}
        onInspectPath={onInspectPath}
        onSubmit={onUpsertRepo}
      />

      <Modal
        open={deletingName !== null}
        onClose={() => setDeletingName(null)}
        title="移出受管仓库"
        widthClass="max-w-md"
        footer={
          <>
            <Button variant="secondary" onClick={() => setDeletingName(null)}>
              取消
            </Button>
            <Button variant="danger" loading={busyKeys.has("save-config")} onClick={confirmDelete}>
              确认移出托管
            </Button>
          </>
        }
      >
        <p className="text-[14px] leading-relaxed text-ink-secondary">
          确定将仓库 <span className="font-semibold text-ink">{deletingName}</span> 从 sync-tool
          自动同步列表中移出吗？
        </p>
        <p className="mt-2 text-[13px] text-ink-muted">
          此操作仅从 config.toml 移除配置并停止文件监听，绝不会删除本地文件夹或任何 Git 提交记录。
        </p>
      </Modal>
    </div>
  );
}
