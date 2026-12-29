import { BellRing } from "lucide-react";
import { Button } from "@/components/ui/Button";
import { Switch } from "@/components/ui/Switch";

interface SystemIntegrationSectionProps {
  autostartEnabled: boolean;
  autostartBusy: boolean;
  notificationsEnabled: boolean;
  testingNotification: boolean;
  onToggleAutostart: (enabled: boolean) => void;
  onToggleNotifications: (enabled: boolean) => void;
  onSendTestNotification: () => void;
}

export function SystemIntegrationSection({
  autostartEnabled,
  autostartBusy,
  notificationsEnabled,
  testingNotification,
  onToggleAutostart,
  onToggleNotifications,
  onSendTestNotification,
}: SystemIntegrationSectionProps) {
  return (
    <section className="rounded-xl border border-border bg-surface p-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="text-[15.5px] font-semibold text-ink">系统集成与桌面通知</h2>
        <Button
          size="sm"
          variant="secondary"
          loading={testingNotification}
          title="立即发送测试通知以验证系统通道（不受下方开关限制）"
          onClick={onSendTestNotification}
        >
          <BellRing className="h-3.5 w-3.5" />
          <span>发送测试通知</span>
        </Button>
      </div>

      <div className="mt-3 divide-y divide-border">
        <Switch
          checked={autostartEnabled}
          disabled={autostartBusy}
          onChange={onToggleAutostart}
          label="开机自动启动（静默驻留托盘）"
          description="写入当前用户启动项（免管理员权限），开机自动携带 --minimized 静默运行不弹窗（实时生效）"
        />
        <Switch
          checked={notificationsEnabled}
          onChange={onToggleNotifications}
          label="开启 Windows 原生异常与提醒通知"
          description="仅在冲突、安全熔断、仓库未就绪、同步异常及 assist 长期未提交时弹出，内置去重不刷屏（点击底部“保存并热重载”生效）"
        />
      </div>
    </section>
  );
}
