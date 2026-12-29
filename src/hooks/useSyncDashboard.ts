import { useCallback, useEffect, useMemo, useRef, useState } from "react";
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
import { formatApiError, parseApiError } from "@/api/errors";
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
  const [initError, setInitError] = useState<string | null>(null);
  const [busyCounts, setBusyCounts] = useState<ReadonlyMap<string, number>>(() => new Map());
  const [toast, setToast] = useState<ToastNotice | null>(null);
  const toastTimerRef = useRef<number | null>(null);
  const mountedRef = useRef(true);
  const initSeqRef = useRef(0);
  const liveSnapshotRef = useRef(false);
  const liveConfigRef = useRef(false);

  const busyKeys: ReadonlySet<string> = useMemo(() => new Set(busyCounts.keys()), [busyCounts]);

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

  const loadInitialState = useCallback(async () => {
    const seq = ++initSeqRef.current;
    setLoading(true);
    setInitError(null);
    liveSnapshotRef.current = false;
    liveConfigRef.current = false;

    // Fetch autostart independently so slow registry probes never delay or clobber core state.
    getAutostartEnabled()
      .then((enabled) => {
        if (mountedRef.current && seq === initSeqRef.current) {
          setAutostartEnabledState(enabled);
        }
      })
      .catch((err: unknown) => {
        if (mountedRef.current && seq === initSeqRef.current) {
          showToast("error", `读取开机自启状态失败：${formatApiError(err)}`);
        }
      });

    try {
      const [snaps, cfg, info] = await Promise.all([
        getRepoSnapshots(),
        getAppConfig(),
        getRuntimeInfo(),
      ]);
      if (!mountedRef.current || seq !== initSeqRef.current) return;
      if (!liveSnapshotRef.current) {
        setSnapshots(snaps);
      }
      if (!liveConfigRef.current) {
        setConfig(cfg);
      }
      setRuntimeInfo(info);
      setInitError(null);
    } catch (err: unknown) {
      if (!mountedRef.current || seq !== initSeqRef.current) return;
      const msg = formatApiError(err);
      setInitError(msg);
      showToast("error", `初始化加载失败：${msg}`);
    } finally {
      if (mountedRef.current && seq === initSeqRef.current) {
        setLoading(false);
      }
    }
  }, [showToast]);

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

    void loadInitialState();

    onSnapshotsUpdated((nextSnapshots) => {
      if (!disposed) {
        liveSnapshotRef.current = true;
        setSnapshots(nextSnapshots);
      }
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenSnapshots = fn;
      })
      .catch((err: unknown) => {
        if (!disposed) {
          showToast("error", `订阅状态事件失败：${formatApiError(err)}`);
        }
      });

    onConfigReloaded((nextConfig) => {
      if (!disposed) {
        liveConfigRef.current = true;
        setConfig(nextConfig);
        setInitError(null);
        getRuntimeInfo()
          .then((info) => {
            if (!disposed) setRuntimeInfo(info);
          })
          .catch(() => {});
      }
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenConfig = fn;
      })
      .catch((err: unknown) => {
        if (!disposed) {
          showToast("error", `订阅配置重载事件失败：${formatApiError(err)}`);
        }
      });

    return () => {
      disposed = true;
      unlistenSnapshots?.();
      unlistenConfig?.();
    };
  }, [loadInitialState, showToast]);

  const runAction = useCallback(
    async <T>(
      key: string,
      action: () => Promise<T>,
      successMessage?: string,
    ): Promise<T | undefined> => {
      setBusyCounts((prev) => {
        const next = new Map(prev);
        next.set(key, (next.get(key) ?? 0) + 1);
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
          setBusyCounts((prev) => {
            const count = prev.get(key);
            if (!count) return prev;
            const next = new Map(prev);
            if (count <= 1) next.delete(key);
            else next.set(key, count - 1);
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
      let persisted = false;
      setBusyCounts((prev) => {
        const next = new Map(prev);
        next.set("save-config", (next.get("save-config") ?? 0) + 1);
        return next;
      });
      try {
        const result = await saveAppConfig(nextConfig);
        const info = await getRuntimeInfo();
        persisted = true;
        if (mountedRef.current) {
          setConfig(result);
          setRuntimeInfo(info);
          setInitError(null);
          showToast("success", successMsg);
        }
      } catch (err: unknown) {
        const parsed = parseApiError(err);
        if (parsed.code === "WATCHER_RELOAD_FAILED") {
          // Config was already persisted and applied to RepoManager; resync UI state cleanly.
          persisted = true;
          try {
            const [latestCfg, info] = await Promise.all([getAppConfig(), getRuntimeInfo()]);
            if (mountedRef.current) {
              setConfig(latestCfg);
              setRuntimeInfo(info);
            }
          } catch {
            // Event listener will reconcile if available.
          }
        }
        if (mountedRef.current) {
          showToast("error", parsed.message);
        }
      } finally {
        if (mountedRef.current) {
          setBusyCounts((prev) => {
            const count = prev.get("save-config");
            if (!count) return prev;
            const next = new Map(prev);
            if (count <= 1) next.delete("save-config");
            else next.set("save-config", count - 1);
            return next;
          });
        }
      }
      return persisted;
    },
    [showToast],
  );

  const handleUpsertRepo = useCallback(
    async (repo: RepoConfig, originalName?: string): Promise<boolean> => {
      if (!config) {
        showToast("error", "配置尚未加载完成，请先重试加载");
        return false;
      }
      if (originalName && !config.repos.some((item) => item.name === originalName)) {
        showToast("error", `仓库“${originalName}”已被外部修改或移出，请关闭弹窗后重试`);
        return false;
      }
      const nextRepos = originalName
        ? config.repos.map((item) => (item.name === originalName ? repo : item))
        : [...config.repos, repo];
      return handleSaveConfig(
        { ...config, repos: nextRepos },
        originalName ? `已更新仓库 ${repo.name} 配置` : `已添加受管仓库 ${repo.name}`,
      );
    },
    [config, handleSaveConfig, showToast],
  );

  const handleRemoveRepo = useCallback(
    async (name: string): Promise<boolean> => {
      if (!config) {
        showToast("error", "配置尚未加载完成，请先重试加载");
        return false;
      }
      const nextRepos = config.repos.filter((item) => item.name !== name);
      return handleSaveConfig(
        { ...config, repos: nextRepos },
        `已将 ${name} 移出托管（本地文件不受影响）`,
      );
    },
    [config, handleSaveConfig, showToast],
  );

  const handleReloadFromDisk = useCallback(async (): Promise<AppConfig | null> => {
    const loaded = await runAction(
      "reload-config",
      async () => {
        const cfg = await reloadConfigFromDisk();
        const info = await getRuntimeInfo();
        if (mountedRef.current) {
          setConfig(cfg);
          setRuntimeInfo(info);
          setInitError(null);
        }
        return cfg;
      },
      "已从磁盘重载配置并同步状态",
    );
    return loaded ?? null;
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
    initError,
    busyKeys,
    toast,
    showToast,
    dismissToast,
    retryInit: loadInitialState,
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
