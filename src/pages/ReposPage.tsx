import { Pause, Play, Plus, RefreshCw, RotateCcw } from "lucide-react";
import { useMemo, useRef, useState } from "react";
import type {
  AppConfig,
  ManagedPathTarget,
  RepoConfig,
  RepoInspection,
  RepoStatusSnapshot,
} from "@/api/types";
import { RepoCard } from "@/components/repos/RepoCard";
import { RepoFormModal } from "@/components/repos/RepoFormModal";
import { ReposEmptyState } from "@/components/repos/ReposEmptyState";
import { isAttentionStatus } from "@/components/repos/StatusBadge";
import { Button } from "@/components/ui/Button";
import { Modal } from "@/components/ui/Modal";

interface ReposPageProps {
  snapshots: RepoStatusSnapshot[];
  config: AppConfig | null;
  loading: boolean;
  initError: string | null;
  busyKeys: ReadonlySet<string>;
  onRetryInit: () => void;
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
  initError,
  busyKeys,
  onRetryInit,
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
  const deletingNameRef = useRef<string | null>(null);
  const savingConfig = busyKeys.has("save-config");

  const stats = useMemo(() => {
    const total = snapshots.length;
    const synced = snapshots.filter((s) => s.status === "synced").length;
    const attention = snapshots.filter((s) => isAttentionStatus(s.status)).length;
    const allPaused = total > 0 && snapshots.every((s) => s.paused);
    return { total, synced, attention, allPaused };
  }, [snapshots]);

  const existingRepos = useMemo(
    () => (config?.repos ?? []).map((r) => ({ name: r.name, path: r.path })),
    [config],
  );

  const openAddModal = () => {
    if (!config) return;
    setEditingRepo(null);
    setModalOpen(true);
  };

  const openEditModal = (name: string) => {
    const found = config?.repos.find((r) => r.name === name) ?? null;
    if (!found) return;
    setEditingRepo(found);
    setModalOpen(true);
  };

  const openDeleteModal = (name: string) => {
    deletingNameRef.current = name;
    setDeletingName(name);
  };

  const closeDeleteModal = () => {
    if (savingConfig) return;
    deletingNameRef.current = null;
    setDeletingName(null);
  };

  const confirmDelete = async () => {
    const target = deletingName;
    if (!target) return;
    const ok = await onRemoveRepo(target);
    if (ok && deletingNameRef.current === target) {
      deletingNameRef.current = null;
      setDeletingName(null);
    }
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
          <Button variant="primary" size="sm" disabled={loading || !config} onClick={openAddModal}>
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
        ) : !config || snapshots.length === 0 ? (
          <ReposEmptyState
            hasConfig={config !== null}
            initError={initError}
            onRetryInit={onRetryInit}
            onAddRepo={openAddModal}
          />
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
                onDelete={openDeleteModal}
                onCopyText={onCopyText}
              />
            ))}
          </div>
        )}
      </div>

      <RepoFormModal
        open={modalOpen}
        editingRepo={editingRepo}
        existingRepos={existingRepos}
        onClose={() => setModalOpen(false)}
        onPickDirectory={onPickDirectory}
        onInspectPath={onInspectPath}
        onSubmit={onUpsertRepo}
      />

      <Modal
        open={deletingName !== null}
        closeDisabled={savingConfig}
        onClose={closeDeleteModal}
        title="移出受管仓库"
        widthClass="max-w-md"
        footer={
          <>
            <Button variant="secondary" disabled={savingConfig} onClick={closeDeleteModal}>
              取消
            </Button>
            <Button variant="danger" loading={savingConfig} onClick={confirmDelete}>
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
