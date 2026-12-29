import { FolderGit2, FolderOpen, ScrollText, Settings } from "lucide-react";
import { useCallback, useMemo, useState } from "react";
import { isAttentionStatus } from "@/components/repos/StatusBadge";
import { Button } from "@/components/ui/Button";
import { Modal } from "@/components/ui/Modal";
import { ToastBanner } from "@/components/ui/ToastBanner";
import { useSyncDashboard } from "@/hooks/useSyncDashboard";
import { LogsPage } from "@/pages/LogsPage";
import { ReposPage } from "@/pages/ReposPage";
import { SettingsPage } from "@/pages/SettingsPage";

type NavTab = "repos" | "settings" | "logs";

export function App() {
  const [activeTab, setActiveTab] = useState<NavTab>("repos");
  const [settingsDirty, setSettingsDirty] = useState(false);
  const [pendingTab, setPendingTab] = useState<NavTab | null>(null);
  const {
    snapshots,
    config,
    runtimeInfo,
    autostartEnabled,
    loading,
    initError,
    busyKeys,
    toast,
    showToast,
    dismissToast,
    retryInit,
    syncAll,
    syncRepo,
    setRepoPaused,
    setAllPaused,
    saveConfig,
    upsertRepo,
    removeRepo,
    reloadFromDisk,
    openPath,
    toggleAutostart,
    sendTestNotification,
    inspectPath,
    pickDirectory,
  } = useSyncDashboard();

  const attentionCount = useMemo(
    () => snapshots.filter((snap) => isAttentionStatus(snap.status)).length,
    [snapshots],
  );

  const repoNames = useMemo(() => (config?.repos ?? []).map((repo) => repo.name), [config]);

  const requestTabChange = useCallback(
    (nextTab: NavTab) => {
      if (nextTab === activeTab) return;
      if (activeTab === "settings" && settingsDirty) {
        setPendingTab(nextTab);
        return;
      }
      setActiveTab(nextTab);
    },
    [activeTab, settingsDirty],
  );

  const confirmDiscardAndSwitch = () => {
    if (!pendingTab) return;
    setSettingsDirty(false);
    setActiveTab(pendingTab);
    setPendingTab(null);
  };

  const handleCopyText = useCallback(
    (text: string, label: string) => {
      navigator.clipboard
        .writeText(text)
        .then(() => showToast("success", `已复制${label}`))
        .catch(() => showToast("error", `复制${label}失败，请手动选中复制`));
    },
    [showToast],
  );

  const navBtnClass = (tab: NavTab) =>
    `flex w-full items-center rounded-lg px-3 py-2 text-[13.5px] font-medium cursor-pointer transition-[background-color,color] duration-150 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent ${
      activeTab === tab
        ? "bg-accent-soft text-accent-ink"
        : "text-ink-secondary hover:bg-surface-hover hover:text-ink"
    }`;

  return (
    <div className="flex h-full w-full overflow-hidden bg-canvas text-ink">
      <aside className="flex w-56 shrink-0 flex-col border-r border-border bg-sidebar">
        <div className="flex items-center gap-3 px-4 py-4">
          <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-accent-solid text-accent-solid-ink shadow-xs">
            <svg viewBox="0 0 24 24" className="h-5 w-5" fill="none" aria-hidden="true">
              <line x1="12" y1="5" x2="12" y2="19" stroke="currentColor" strokeWidth="2.2" />
              <circle cx="12" cy="5" r="2.4" fill="currentColor" opacity="0.65" />
              <circle cx="12" cy="12" r="2.5" fill="currentColor" />
              <circle cx="12" cy="19" r="2.2" fill="currentColor" />
            </svg>
          </div>
          <div className="min-w-0">
            <div className="text-[15.5px] font-bold tracking-[-0.02em] text-ink">sync-tool</div>
            <div className="text-[12px] text-ink-muted tabular-nums">
              v{runtimeInfo?.app_version ?? "0.1.0"} · 线性同步
            </div>
          </div>
        </div>

        <nav aria-label="主导航" className="flex-1 space-y-1 px-2.5 py-2">
          <button
            type="button"
            aria-current={activeTab === "repos" ? "page" : undefined}
            onClick={() => requestTabChange("repos")}
            className={`${navBtnClass("repos")} justify-between`}
          >
            <span className="inline-flex items-center gap-2.5">
              <FolderGit2 className="h-4 w-4" />
              <span>仓库总览</span>
            </span>
            {attentionCount > 0 ? (
              <span className="rounded-full bg-danger-badge-bg px-1.5 py-0 text-[11px] font-semibold text-danger-badge-ink tabular-nums">
                {attentionCount}
                <span className="sr-only"> 个需要关注</span>
              </span>
            ) : null}
          </button>

          <button
            type="button"
            aria-current={activeTab === "settings" ? "page" : undefined}
            onClick={() => requestTabChange("settings")}
            className={`${navBtnClass("settings")} justify-between`}
          >
            <span className="inline-flex items-center gap-2.5">
              <Settings className="h-4 w-4" />
              <span>全局设置</span>
            </span>
            {settingsDirty ? (
              <>
                <span
                  title="存在未保存的更改"
                  aria-hidden="true"
                  className="h-2 w-2 rounded-full bg-status-warn"
                />
                <span className="sr-only">（存在未保存的更改）</span>
              </>
            ) : null}
          </button>

          <button
            type="button"
            aria-current={activeTab === "logs" ? "page" : undefined}
            onClick={() => requestTabChange("logs")}
            className={`${navBtnClass("logs")} gap-2.5`}
          >
            <ScrollText className="h-4 w-4" />
            <span>实时日志</span>
          </button>
        </nav>

        <div className="space-y-1 border-t border-border px-2.5 py-3">
          <button
            type="button"
            onClick={() => openPath({ kind: "config_dir" })}
            className="flex w-full items-center gap-2 rounded-lg px-3 py-1.5 text-[12.5px] text-ink-secondary hover:bg-surface-hover hover:text-ink cursor-pointer transition-[background-color,color] duration-150 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
          >
            <FolderOpen className="h-3.5 w-3.5" />
            <span>打开配置目录</span>
          </button>
          <p className="px-3 pt-1 text-[11.5px] leading-relaxed text-ink-muted">
            关闭本窗口将释放界面内存，后台同步继续驻留系统托盘。
          </p>
        </div>
      </aside>

      <main className="min-w-0 flex-1 overflow-hidden">
        {activeTab === "repos" ? (
          <ReposPage
            snapshots={snapshots}
            config={config}
            loading={loading}
            initError={initError}
            busyKeys={busyKeys}
            onRetryInit={retryInit}
            onSyncAll={syncAll}
            onSyncRepo={syncRepo}
            onTogglePauseAll={setAllPaused}
            onTogglePauseRepo={setRepoPaused}
            onReloadFromDisk={reloadFromDisk}
            onOpenPath={openPath}
            onPickDirectory={pickDirectory}
            onInspectPath={inspectPath}
            onUpsertRepo={upsertRepo}
            onRemoveRepo={removeRepo}
            onCopyText={handleCopyText}
          />
        ) : null}

        {activeTab === "settings" ? (
          <SettingsPage
            config={config}
            runtimeInfo={runtimeInfo}
            initError={initError}
            autostartEnabled={autostartEnabled}
            autostartBusy={busyKeys.has("autostart")}
            testingNotification={busyKeys.has("test-notification")}
            reloading={busyKeys.has("reload-config")}
            onRetryInit={retryInit}
            onDirtyChange={setSettingsDirty}
            onSaveConfig={saveConfig}
            onOpenPath={openPath}
            onReloadFromDisk={reloadFromDisk}
            onToggleAutostart={toggleAutostart}
            onSendTestNotification={sendTestNotification}
          />
        ) : null}

        {activeTab === "logs" ? (
          <LogsPage repoNames={repoNames} onOpenPath={openPath} onCopyText={handleCopyText} />
        ) : null}
      </main>

      <Modal
        open={pendingTab !== null}
        onClose={() => setPendingTab(null)}
        title="存在未保存的设置更改"
        widthClass="max-w-md"
        footer={
          <>
            <Button variant="secondary" onClick={() => setPendingTab(null)}>
              留在此页
            </Button>
            <Button variant="danger" onClick={confirmDiscardAndSwitch}>
              放弃更改并切换
            </Button>
          </>
        }
      >
        <p className="text-[14px] leading-relaxed text-ink-secondary">
          你在「全局设置」中的修改尚未保存。直接离开将丢弃当前未保存的草稿，确定要切换页面吗？
        </p>
      </Modal>

      {toast ? (
        <ToastBanner kind={toast.kind} message={toast.message} onDismiss={dismissToast} />
      ) : null}
    </div>
  );
}
