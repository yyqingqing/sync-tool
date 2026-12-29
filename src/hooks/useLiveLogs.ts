import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { getRecentLogs } from "@/api/commands";
import { formatApiError } from "@/api/errors";
import { onSnapshotsUpdated } from "@/api/events";
import type { LogEntry } from "@/api/types";

export type LogLevelFilter = "ALL" | "INFO" | "WARN" | "ERROR";

export interface KeyedLogEntry extends LogEntry {
  uid: string;
}

function attachStableKeys(entries: LogEntry[]): KeyedLogEntry[] {
  const counts = new Map<string, number>();
  return entries.map((entry) => {
    const base = `${entry.timestamp}|${entry.level}|${entry.target}|${entry.message}`;
    const seen = (counts.get(base) ?? 0) + 1;
    counts.set(base, seen);
    return { ...entry, uid: `${base}#${seen}` };
  });
}

function isBoundaryBefore(message: string, idx: number): boolean {
  if (idx === 0) return true;
  const ch = message[idx - 1];
  if (ch === "(") return true;
  if (ch === " " && idx >= 2 && message[idx - 2] === ",") return true;
  return false;
}

function isBoundaryAfter(ch: string | undefined): boolean {
  return ch === undefined || ch === ")" || ch === ",";
}

/** Exact boundary match for `repo=<name>` matching Rust `RingBufferLayer` field formatting. */
function matchesRepoTag(message: string, repoName: string): boolean {
  const token = `repo=${repoName}`;
  let fromIndex = 0;
  while (fromIndex <= message.length - token.length) {
    const idx = message.indexOf(token, fromIndex);
    if (idx === -1) return false;
    const after = idx + token.length < message.length ? message[idx + token.length] : undefined;
    if (isBoundaryBefore(message, idx) && isBoundaryAfter(after)) {
      return true;
    }
    fromIndex = idx + 1;
  }
  return false;
}

export function useLiveLogs(repoNames: string[]) {
  const [logs, setLogs] = useState<KeyedLogEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [levelFilter, setLevelFilter] = useState<LogLevelFilter>("ALL");
  const [repoFilter, setRepoFilter] = useState<string>("ALL");
  const [query, setQuery] = useState("");
  const reqSeqRef = useRef(0);
  const mountedRef = useRef(true);

  const fetchLogs = useCallback(async (showSpinner: boolean, surfaceError: boolean) => {
    const seq = ++reqSeqRef.current;
    if (showSpinner) setRefreshing(true);
    try {
      const entries = await getRecentLogs(300);
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setLogs(attachStableKeys(entries));
      setError(null);
    } catch (err: unknown) {
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      if (surfaceError) {
        setError(formatApiError(err));
      }
    } finally {
      if (mountedRef.current && seq === reqSeqRef.current) {
        setLoading(false);
        if (showSpinner) setRefreshing(false);
      }
    }
  }, []);

  const refresh = useCallback(() => fetchLogs(true, true), [fetchLogs]);

  useEffect(() => {
    mountedRef.current = true;
    let disposed = false;
    let unlisten: (() => void) | undefined;

    void fetchLogs(false, true);

    onSnapshotsUpdated(() => {
      if (!disposed) {
        void fetchLogs(false, false);
      }
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});

    return () => {
      disposed = true;
      mountedRef.current = false;
      unlisten?.();
    };
  }, [fetchLogs]);

  const effectiveRepoFilter =
    repoFilter === "ALL" || repoNames.includes(repoFilter) ? repoFilter : "ALL";

  const filteredLogs = useMemo(() => {
    const normalizedQuery = query.trim().toLowerCase();
    return logs
      .filter((entry) => {
        if (levelFilter !== "ALL" && entry.level.toUpperCase() !== levelFilter) {
          return false;
        }
        if (effectiveRepoFilter !== "ALL" && !matchesRepoTag(entry.message, effectiveRepoFilter)) {
          return false;
        }
        if (normalizedQuery.length > 0) {
          const haystack =
            `${entry.timestamp} ${entry.level} ${entry.target} ${entry.message}`.toLowerCase();
          return haystack.includes(normalizedQuery);
        }
        return true;
      })
      .slice()
      .reverse();
  }, [logs, levelFilter, effectiveRepoFilter, query]);

  return {
    logs,
    filteredLogs,
    loading,
    refreshing,
    error,
    levelFilter,
    setLevelFilter,
    repoFilter: effectiveRepoFilter,
    setRepoFilter,
    query,
    setQuery,
    refresh,
  };
}
