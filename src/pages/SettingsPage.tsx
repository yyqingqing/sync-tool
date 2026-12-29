import { RotateCcw, Save } from "lucide-react";
import type { AppConfig, ManagedPathTarget, RuntimeInfo } from "@/api/types";
import { CommitTemplateSection } from "@/components/settings/CommitTemplateSection";
import { RuntimePathsSection } from "@/components/settings/RuntimePathsSection";
import { SafetySection } from "@/components/settings/SafetySection";
import { SystemIntegrationSection } from "@/components/settings/SystemIntegrationSection";
import { Button } from "@/components/ui/Button";
import { Switch } from "@/components/ui/Switch";
import { DEFAULT_IGNORE_PATTERNS, useAppConfigForm } from "@/hooks/useAppConfigForm";

interface SettingsPageProps {
  config: AppConfig | null;
  runtimeInfo: RuntimeInfo | null;
  autostartEnabled: boolean;
  autostartBusy: boolean;
  testingNotification: boolean;
  reloading: boolean;
  onSaveConfig: (nextConfig: AppConfig, successMsg?: string) => Promise<boolean>;
  onOpenPath: (target: ManagedPathTarget) => void;
  onReloadFromDisk: () => Promise<boolean>;
  onToggleAutostart: (enabled: boolean) => void;
  onSendTestNotification: () => void;
}

export function SettingsPage({
  config,
  runtimeInfo,
  autostartEnabled,
  autostartBusy,
  testingNotification,
  reloading,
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
    requestSyncFromNextReload,
    save,
  } = useAppConfigForm(config, onSaveConfig);

  const handleReload = async () => {
    requestSyncFromNextReload();
    await onReloadFromDisk();
  };

  if (!general || !safety) {
    return (
      <div className="flex h-full items-center justify-center text-[13.5px] text-ink-muted">
        正在加载全局配置...
      </div>
    );
  }

  const previewHost =
    general.machine_name?.trim() || runtimeInfo?.effective_machine_name || "HomePC";

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <header className="flex items-center justify-between gap-4 border-b border-border bg-surface px-6 py-4">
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

          <section className="rounded-xl border border-border bg-surface p-5">
            <h2 className="text-[15.5px] font-semibold text-ink">同步周期与电源生命周期</h2>
            <div className="mt-4 grid grid-cols-2 gap-4">
              <label className="block">
                <span className="text-[13px] font-medium text-ink">后台拉取巡检间隔（秒）</span>
                <input
                  type="number"
                  min={30}
                  step={1}
                  value={
                    Number.isFinite(general.poll_interval_seconds)
                      ? general.poll_interval_seconds
                      : ""
                  }
                  onChange={(e) =>
                    updateGeneral({
                      poll_interval_seconds:
                        e.target.value === "" ? Number.NaN : Number(e.target.value),
                    })
                  }
                  className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 text-[13.5px] text-ink tabular-nums focus:border-accent focus:outline-none"
                />
                <span className="mt-1 block text-[12px] text-ink-muted">
                  默认 300 秒（5 分钟），最小 30 秒
                </span>
              </label>

              <label className="block">
                <span className="text-[13px] font-medium text-ink">Git 命令超时上限（秒）</span>
                <input
                  type="number"
                  min={5}
                  step={1}
                  value={
                    Number.isFinite(general.git_timeout_seconds) ? general.git_timeout_seconds : ""
                  }
                  onChange={(e) =>
                    updateGeneral({
                      git_timeout_seconds:
                        e.target.value === "" ? Number.NaN : Number(e.target.value),
                    })
                  }
                  className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 text-[13.5px] text-ink tabular-nums focus:border-accent focus:outline-none"
                />
                <span className="mt-1 block text-[12px] text-ink-muted">
                  断网或代理未就绪时超时自动降级为离线待推
                </span>
              </label>

              <label className="block">
                <span className="text-[13px] font-medium text-ink">
                  本机设备标识 (machine_name)
                </span>
                <input
                  type="text"
                  value={general.machine_name ?? ""}
                  placeholder={`留空自动使用 ${runtimeInfo?.effective_machine_name ?? "主机名"}`}
                  onChange={(e) => updateGeneral({ machine_name: e.target.value || null })}
                  className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 text-[13.5px] text-ink focus:border-accent focus:outline-none"
                />
              </label>

              <label className="block">
                <span className="text-[13px] font-medium text-ink">
                  自定义 git.exe 路径（可选）
                </span>
                <input
                  type="text"
                  value={general.git_path ?? ""}
                  placeholder="留空默认调用系统 PATH 中的 git"
                  onChange={(e) => updateGeneral({ git_path: e.target.value || null })}
                  className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 font-mono text-[13px] text-ink focus:border-accent focus:outline-none"
                />
              </label>
            </div>

            <div className="mt-4 divide-y divide-border border-t border-border">
              <Switch
                checked={general.sync_on_lock}
                onChange={(checked) => updateGeneral({ sync_on_lock: checked })}
                label="锁屏（Win+L）时自动收尾同步"
                description="离开座位锁屏时对有改动的仓库立即打包提交并推送"
              />
              <Switch
                checked={general.sync_on_sleep_or_shutdown}
                onChange={(checked) => updateGeneral({ sync_on_sleep_or_shutdown: checked })}
                label="休眠或关机前自动收尾同步"
                description="捕获 Windows 电源挂起与关机广播，尽量将改动落盘上云"
              />
              <Switch
                checked={general.pull_on_unlock_or_wake}
                onChange={(checked) => updateGeneral({ pull_on_unlock_or_wake: checked })}
                label="解锁或唤醒后立即拉取远端更新"
                description="回到电脑时第一时间同步其他设备的最新改动"
              />
              <Switch
                checked={general.catch_up_missed_schedule}
                onChange={(checked) => updateGeneral({ catch_up_missed_schedule: checked })}
                label="重启后自动补打错过的定点打卡"
                description="scheduled 策略在关机遗留未提交改动时自动补打最近一个已过时刻"
              />
            </div>
          </section>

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
