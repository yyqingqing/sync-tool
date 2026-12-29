import { AlertCircle, RefreshCw, RotateCcw, Save } from "lucide-react";
import { useEffect } from "react";
import type { AppConfig, ManagedPathTarget, RuntimeInfo } from "@/api/types";
import { CommitTemplateSection } from "@/components/settings/CommitTemplateSection";
import { RuntimePathsSection } from "@/components/settings/RuntimePathsSection";
import { SafetySection } from "@/components/settings/SafetySection";
import { SyncLifecycleSection } from "@/components/settings/SyncLifecycleSection";
import { SystemIntegrationSection } from "@/components/settings/SystemIntegrationSection";
import { Button } from "@/components/ui/Button";
import {
  DEFAULT_IGNORE_PATTERNS,
  sanitizeMachineName,
  useAppConfigForm,
} from "@/hooks/useAppConfigForm";

interface SettingsPageProps {
  config: AppConfig | null;
  runtimeInfo: RuntimeInfo | null;
  initError: string | null;
  autostartEnabled: boolean;
  autostartBusy: boolean;
  testingNotification: boolean;
  reloading: boolean;
  onRetryInit: () => void;
  onDirtyChange: (dirty: boolean) => void;
  onSaveConfig: (nextConfig: AppConfig, successMsg?: string) => Promise<boolean>;
  onOpenPath: (target: ManagedPathTarget) => void;
  onReloadFromDisk: () => Promise<AppConfig | null>;
  onToggleAutostart: (enabled: boolean) => void;
  onSendTestNotification: () => void;
}

export function SettingsPage({
  config,
  runtimeInfo,
  initError,
  autostartEnabled,
  autostartBusy,
  testingNotification,
  reloading,
  onRetryInit,
  onDirtyChange,
  onSaveConfig,
  onOpenPath,
  onReloadFromDisk,
  onToggleAutostart,
  onSendTestNotification,
}: SettingsPageProps) {
  const {
    general,
    safety,
    isDirty,
    saving,
    validationError,
    updateGeneral,
    updateSafety,
    discard,
    resetTo,
    save,
  } = useAppConfigForm(config, onSaveConfig);

  useEffect(() => {
    onDirtyChange(isDirty);
    return () => onDirtyChange(false);
  }, [isDirty, onDirtyChange]);

  const handleReload = async () => {
    const reloaded = await onReloadFromDisk();
    if (reloaded) {
      resetTo(reloaded);
    }
  };

  if (!general || !safety) {
    if (initError) {
      return (
        <div className="flex h-full items-center justify-center p-6">
          <div className="max-w-md rounded-xl border border-status-danger-border bg-status-danger-bg p-6 text-center text-status-danger">
            <AlertCircle className="mx-auto h-7 w-7" />
            <h2 className="mt-3 text-[16px] font-semibold">无法加载全局设置</h2>
            <p className="mt-1.5 text-[13px] opacity-90">{initError}</p>
            <div className="mt-4 flex justify-center">
              <Button variant="secondary" size="sm" onClick={onRetryInit}>
                <RefreshCw className="h-3.5 w-3.5" />
                <span>重试加载</span>
              </Button>
            </div>
          </div>
        </div>
      );
    }
    return (
      <div className="flex h-full items-center justify-center text-[13.5px] text-ink-muted">
        正在加载全局配置...
      </div>
    );
  }

  const rawHost = general.machine_name?.trim() || runtimeInfo?.effective_machine_name || "HomePC";
  const previewHost = sanitizeMachineName(rawHost);

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <header className="flex flex-wrap items-center justify-between gap-4 border-b border-border bg-surface px-6 py-4">
        <div>
          <h1 className="text-[19px] font-semibold tracking-[-0.015em] text-ink">全局与安全设置</h1>
          <p className="mt-0.5 text-[13px] text-ink-muted">
            修改后原子写入外部 config.toml 并即时热重载到后台同步引擎与文件监听器
          </p>
        </div>
        <Button variant="ghost" size="sm" loading={reloading} onClick={handleReload}>
          <RotateCcw className={`h-3.5 w-3.5 ${reloading ? "animate-spin" : ""}`} />
          <span>从磁盘重载</span>
        </Button>
      </header>

      <div className="flex-1 overflow-y-auto px-6 py-5">
        <div className="mx-auto max-w-4xl space-y-5 pb-12">
          <SystemIntegrationSection
            autostartEnabled={autostartEnabled}
            autostartBusy={autostartBusy}
            notificationsEnabled={general.notifications_enabled}
            testingNotification={testingNotification}
            onToggleAutostart={onToggleAutostart}
            onToggleNotifications={(checked) => updateGeneral({ notifications_enabled: checked })}
            onSendTestNotification={onSendTestNotification}
          />

          <SyncLifecycleSection
            general={general}
            runtimeInfo={runtimeInfo}
            onUpdate={updateGeneral}
          />

          <CommitTemplateSection
            general={general}
            previewHost={previewHost}
            onUpdate={updateGeneral}
          />

          <SafetySection
            safety={safety}
            defaultPatterns={DEFAULT_IGNORE_PATTERNS}
            onUpdate={updateSafety}
          />

          {runtimeInfo ? (
            <RuntimePathsSection runtimeInfo={runtimeInfo} onOpenPath={onOpenPath} />
          ) : null}
        </div>
      </div>

      {isDirty ? (
        <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border bg-surface px-6 py-3 shadow-sm">
          <div className="text-[13px]">
            {validationError ? (
              <span className="font-medium text-status-danger">{validationError}</span>
            ) : (
              <span className="text-ink-secondary">存在未保存的设置更改</span>
            )}
          </div>
          <div className="flex items-center gap-2">
            <Button variant="secondary" size="sm" onClick={discard} disabled={saving}>
              放弃更改
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={saving}
              disabled={validationError !== null}
              onClick={save}
            >
              <Save className="h-3.5 w-3.5" />
              <span>保存并热重载</span>
            </Button>
          </div>
        </div>
      ) : null}
    </div>
  );
}
