import { useCallback, useEffect, useRef, useState } from "react";
import {
  getAppConfig,
  getAutostartEnabled,
  getRepoSnapshots,
  getRuntimeInfo,
  inspectRepoPath,
  openManagedPath,
  pickRepoDirectory,
  reloadConfigFromDisk,
  saveAppConfig,
  sendTestNotification,
  setAllPaused,
  setAutostartEnabled,
  setRepoPaused,
  syncAll,
  syncRepo,
} from "@/api/commands";
import { formatApiError } from "@/api/errors";
import { onConfigReloaded, onSnapshotsUpdated } from "@/api/events";
import type {
  AppConfig,
  ManagedPathTarget,
  RepoConfig,
  RepoInspection,
  RepoStatusSnapshot,
  RuntimeInfo,
} from "@/api/types";

export interface ToastNotice {
  id: number;
  kind: "success" | "error";
  message: string;
}

export function useSyncDashboard() {
  const [snapshots, setSnapshots] = useState<RepoStatusSnapshot[]>([]);
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [runtimeInfo, setRuntimeInfo] = useState<RuntimeInfo | null>(null);
  const [autostartEnabled, setAutostartEnabledState] = useState(false);
  const [loading, setLoading] = useState(true);
  const [busyKeys, setBusyKeys] = useState<ReadonlySet<string>>(() => new Set());
  const [toast, setToast] = useState<ToastNotice | null>(null);
  const toastTimerRef = useRef<number | null>(null);
  const mountedRef = useRef(true);

  const showToast = useCallback((kind: "success" | "error", message: string) => {
    if (toastTimerRef.current !== null) {
      window.clearTimeout(toastTimerRef.current);
    }
    const id = Date.now();
    setToast({ id, kind, message });
    toastTimerRef.current = window.setTimeout(() => {
      setToast((current) => (current?.id === id ? null : current));
      toastTimerRef.current = null;
    }, 4500);
  }, []);

  const dismissToast = useCallback(() => {
    if (toastTimerRef.current !== null) {
      window.clearTimeout(toastTimerRef.current);
      toastTimerRef.current = null;
    }
    setToast(null);
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (toastTimerRef.current !== null) {
        window.clearTimeout(toastTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    let disposed = false;
    let unlistenSnapshots: (() => void) | undefined;
    let unlistenConfig: (() => void) | undefined;

    Promise.all([
      getRepoSnapshots(),
      getAppConfig(),
      getRuntimeInfo(),
      getAutostartEnabled()
        .then((enabled) => ({ enabled, error: null as unknown }))
        .catch((err: unknown) => ({ enabled: false, error: err })),
    ])
      .then(([snaps, cfg, info, autostart]) => {
        if (disposed) return;
        setSnapshots(snaps);
        setConfig(cfg);
        setRuntimeInfo(info);
        setAutostartEnabledState(autostart.enabled);
        if (autostart.error !== null) {
          showToast("error", `读取开机自启状态失败：${formatApiError(autostart.error)}`);
        }
      })
      .catch((err: unknown) => {
        if (!disposed) {
          showToast("error", `初始化加载失败：${formatApiError(err)}`);
        }
      })
      .finally(() => {
        if (!disposed) {
          setLoading(false);
        }
      });

    onSnapshotsUpdated((nextSnapshots) => {
      if (!disposed) {
        setSnapshots(nextSnapshots);
      }
    }).then((fn) => {
      if (disposed) fn();
      else unlistenSnapshots = fn;
    });

    onConfigReloaded((nextConfig) => {
      if (!disposed) {
        setConfig(nextConfig);
        getRuntimeInfo()
          .then((info) => {
            if (!disposed) setRuntimeInfo(info);
          })
          .catch(() => {});
      }
    }).then((fn) => {
      if (disposed) fn();
      else unlistenConfig = fn;
    });

    return () => {
      disposed = true;
      unlistenSnapshots?.();
      unlistenConfig?.();
    };
  }, [showToast]);

  const runAction = useCallback(
    async <T>(
      key: string,
      action: () => Promise<T>,
      successMessage?: string,
    ): Promise<T | undefined> => {
      setBusyKeys((prev) => {
        const next = new Set(prev);
        next.add(key);
        return next;
      });
      try {
        const result = await action();
        if (mountedRef.current && successMessage) {
          showToast("success", successMessage);
        }
        return result;
      } catch (err: unknown) {
        if (mountedRef.current) {
          showToast("error", formatApiError(err));
        }
        return undefined;
      } finally {
        if (mountedRef.current) {
          setBusyKeys((prev) => {
            if (!prev.has(key)) return prev;
            const next = new Set(prev);
            next.delete(key);
            return next;
          });
        }
      }
    },
    [showToast],
  );

  const handleSyncAll = useCallback(async () => {
    await runAction("sync-all", () => syncAll(), "已触发全部仓库立即同步");
  }, [runAction]);

  const handleSyncRepo = useCallback(
    async (name: string) => {
      await runAction(`sync:${name}`, () => syncRepo(name), `已触发仓库 ${name} 立即同步`);
    },
    [runAction],
  );

  const handleSetRepoPaused = useCallback(
    async (name: string, paused: boolean) => {
      await runAction(
        `pause:${name}`,
        () => setRepoPaused(name, paused),
        paused ? `已暂停仓库 ${name} 的自动同步` : `已恢复仓库 ${name} 的自动同步`,
      );
    },
    [runAction],
  );

  const handleSetAllPaused = useCallback(
    async (paused: boolean) => {
      await runAction(
        "pause-all",
        () => setAllPaused(paused),
        paused ? "已暂停全部仓库自动同步" : "已恢复全部仓库自动同步",
      );
    },
    [runAction],
  );

  const handleSaveConfig = useCallback(
    async (nextConfig: AppConfig, successMsg = "配置已保存并热重载生效"): Promise<boolean> => {
      const saved = await runAction(
        "save-config",
        async () => {
          const result = await saveAppConfig(nextConfig);
          const info = await getRuntimeInfo();
          if (mountedRef.current) {
            setConfig(result);
            setRuntimeInfo(info);
          }
          return result;
        },
        successMsg,
      );
      return saved !== undefined;
    },
    [runAction],
  );

  const handleUpsertRepo = useCallback(
    async (repo: RepoConfig, originalName?: string): Promise<boolean> => {
      if (!config) return false;
      const nextRepos = originalName
        ? config.repos.map((item) => (item.name === originalName ? repo : item))
        : [...config.repos, repo];
      return handleSaveConfig(
        { ...config, repos: nextRepos },
        originalName ? `已更新仓库 ${repo.name} 配置` : `已添加受管仓库 ${repo.name}`,
      );
    },
    [config, handleSaveConfig],
  );

  const handleRemoveRepo = useCallback(
    async (name: string): Promise<boolean> => {
      if (!config) return false;
      const nextRepos = config.repos.filter((item) => item.name !== name);
      return handleSaveConfig(
        { ...config, repos: nextRepos },
        `已将 ${name} 移出托管（本地文件不受影响）`,
      );
    },
    [config, handleSaveConfig],
  );

  const handleReloadFromDisk = useCallback(async (): Promise<boolean> => {
    const loaded = await runAction(
      "reload-config",
      async () => {
        const cfg = await reloadConfigFromDisk();
        const info = await getRuntimeInfo();
        if (mountedRef.current) {
          setConfig(cfg);
          setRuntimeInfo(info);
        }
        return cfg;
      },
      "已从磁盘重载配置并同步状态",
    );
    return loaded !== undefined;
  }, [runAction]);

  const handleOpenPath = useCallback(
    async (target: ManagedPathTarget) => {
      await runAction("open-path", () => openManagedPath(target));
    },
    [runAction],
  );

  const handleToggleAutostart = useCallback(
    async (enabled: boolean) => {
      const next = await runAction("autostart", () => setAutostartEnabled(enabled));
      if (!mountedRef.current || next === undefined) return;
      setAutostartEnabledState(next);
      if (next === enabled) {
        showToast("success", enabled ? "已开启开机自动启动（静默驻留托盘）" : "已关闭开机自动启动");
      } else {
        showToast("error", "系统启动项状态未按预期生效，请检查 Windows 启动应用设置或安全软件拦截");
      }
    },
    [runAction, showToast],
  );

  const handleSendTestNotification = useCallback(async () => {
    await runAction("test-notification", () => sendTestNotification(), "已发送系统测试通知");
  }, [runAction]);

  const handleInspectPath = useCallback(async (path: string): Promise<RepoInspection> => {
    try {
      return await inspectRepoPath(path);
    } catch (err: unknown) {
      throw new Error(formatApiError(err));
    }
  }, []);

  const handlePickDirectory = useCallback(async (): Promise<string | null> => {
    try {
      return await pickRepoDirectory();
    } catch (err: unknown) {
      showToast("error", `打开目录选择框失败：${formatApiError(err)}`);
      return null;
    }
  }, [showToast]);

  return {
    snapshots,
    config,
    runtimeInfo,
    autostartEnabled,
    loading,
    busyKeys,
    toast,
    showToast,
    dismissToast,
    syncAll: handleSyncAll,
    syncRepo: handleSyncRepo,
    setRepoPaused: handleSetRepoPaused,
    setAllPaused: handleSetAllPaused,
    saveConfig: handleSaveConfig,
    upsertRepo: handleUpsertRepo,
    removeRepo: handleRemoveRepo,
    reloadFromDisk: handleReloadFromDisk,
    openPath: handleOpenPath,
    toggleAutostart: handleToggleAutostart,
    sendTestNotification: handleSendTestNotification,
    inspectPath: handleInspectPath,
    pickDirectory: handlePickDirectory,
  };
}
