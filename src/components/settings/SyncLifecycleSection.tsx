import type { GeneralConfig, RuntimeInfo } from "@/api/types";
import { Switch } from "@/components/ui/Switch";

interface SyncLifecycleSectionProps {
  general: GeneralConfig;
  runtimeInfo: RuntimeInfo | null;
  onUpdate: (patch: Partial<GeneralConfig>) => void;
}

export function SyncLifecycleSection({
  general,
  runtimeInfo,
  onUpdate,
}: SyncLifecycleSectionProps) {
  return (
    <section className="rounded-xl border border-border bg-surface p-5">
      <h2 className="text-[15.5px] font-semibold text-ink">同步周期与电源生命周期</h2>
      <div className="mt-4 grid grid-cols-2 gap-4">
        <label className="block">
          <span className="text-[13px] font-medium text-ink">后台拉取巡检间隔（秒）</span>
          <input
            type="number"
            min={30}
            max={86400}
            step={1}
            value={
              Number.isFinite(general.poll_interval_seconds) ? general.poll_interval_seconds : ""
            }
            onChange={(e) =>
              onUpdate({
                poll_interval_seconds: e.target.value === "" ? Number.NaN : Number(e.target.value),
              })
            }
            className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 text-[13.5px] text-ink tabular-nums focus:border-accent focus:outline-none"
          />
          <span className="mt-1 block text-[12px] text-ink-muted">
            默认 300 秒（5 分钟），范围 30 ~ 86400 秒
          </span>
        </label>

        <label className="block">
          <span className="text-[13px] font-medium text-ink">Git 命令超时上限（秒）</span>
          <input
            type="number"
            min={5}
            max={600}
            step={1}
            value={Number.isFinite(general.git_timeout_seconds) ? general.git_timeout_seconds : ""}
            onChange={(e) =>
              onUpdate({
                git_timeout_seconds: e.target.value === "" ? Number.NaN : Number(e.target.value),
              })
            }
            className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 text-[13.5px] text-ink tabular-nums focus:border-accent focus:outline-none"
          />
          <span className="mt-1 block text-[12px] text-ink-muted">
            断网或代理未就绪时超时自动降级为离线待推（5 ~ 600 秒）
          </span>
        </label>

        <label className="block">
          <span className="text-[13px] font-medium text-ink">本机设备标识 (machine_name)</span>
          <input
            type="text"
            value={general.machine_name ?? ""}
            placeholder={`留空自动使用 ${runtimeInfo?.effective_machine_name ?? "主机名"}`}
            onChange={(e) => onUpdate({ machine_name: e.target.value || null })}
            className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 text-[13.5px] text-ink focus:border-accent focus:outline-none"
          />
        </label>

        <label className="block">
          <span className="text-[13px] font-medium text-ink">自定义 git.exe 路径（可选）</span>
          <input
            type="text"
            value={general.git_path ?? ""}
            placeholder="留空默认调用系统 PATH 中的 git"
            onChange={(e) => onUpdate({ git_path: e.target.value || null })}
            className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 font-mono text-[13px] text-ink focus:border-accent focus:outline-none"
          />
        </label>
      </div>

      <div className="mt-4 divide-y divide-border border-t border-border">
        <Switch
          checked={general.sync_on_lock}
          onChange={(checked) => onUpdate({ sync_on_lock: checked })}
          label="锁屏（Win+L）时自动收尾同步"
          description="离开座位锁屏时对有改动的仓库立即打包提交并推送"
        />
        <Switch
          checked={general.sync_on_sleep_or_shutdown}
          onChange={(checked) => onUpdate({ sync_on_sleep_or_shutdown: checked })}
          label="休眠或关机前自动收尾同步"
          description="捕获 Windows 电源挂起与关机广播，尽量将改动落盘上云"
        />
        <Switch
          checked={general.pull_on_unlock_or_wake}
          onChange={(checked) => onUpdate({ pull_on_unlock_or_wake: checked })}
          label="解锁或唤醒后立即拉取远端更新"
          description="回到电脑时第一时间同步其他设备的最新改动"
        />
        <Switch
          checked={general.catch_up_missed_schedule}
          onChange={(checked) => onUpdate({ catch_up_missed_schedule: checked })}
          label="重启后自动补打错过的定点打卡"
          description="scheduled 策略在关机遗留未提交改动时自动补打最近一个已过时刻"
        />
      </div>
    </section>
  );
}
