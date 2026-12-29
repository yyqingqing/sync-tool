import { useCallback, useEffect, useMemo, useState } from "react";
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

function isBoundaryBefore(ch: string | undefined): boolean {
  return ch === undefined || ch === "(" || ch === "," || /\s/.test(ch);
}

function isBoundaryAfter(ch: string | undefined): boolean {
  return ch === undefined || ch === ")" || ch === "," || /\s/.test(ch);
}

/** Exact boundary match for `repo=<name>` so `notes` never false-matches `notes-work`. */
function matchesRepoTag(message: string, repoName: string): boolean {
  const token = `repo=${repoName}`;
  let fromIndex = 0;
  while (fromIndex <= message.length - token.length) {
    const idx = message.indexOf(token, fromIndex);
    if (idx === -1) return false;
    const before = idx > 0 ? message[idx - 1] : undefined;
    const after = idx + token.length < message.length ? message[idx + token.length] : undefined;
    if (isBoundaryBefore(before) && isBoundaryAfter(after)) {
      return true;
    }
    fromIndex = idx + 1;
  }
  return false;
}

export function useLiveLogs(repoNames: string[]) {
  const [logs, setLogs] = useState<KeyedLogEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [levelFilter, setLevelFilter] = useState<LogLevelFilter>("ALL");
  const [repoFilter, setRepoFilter] = useState<string>("ALL");
  const [query, setQuery] = useState("");

  const refresh = useCallback(async () => {
    try {
      const entries = await getRecentLogs(300);
      setLogs(attachStableKeys(entries));
      setError(null);
    } catch (err: unknown) {
      setError(formatApiError(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;

    getRecentLogs(300)
      .then((entries) => {
        if (!disposed) {
          setLogs(attachStableKeys(entries));
          setError(null);
        }
      })
      .catch((err: unknown) => {
        if (!disposed) {
          setError(formatApiError(err));
        }
      })
      .finally(() => {
        if (!disposed) setLoading(false);
      });

    onSnapshotsUpdated(() => {
      if (disposed) return;
      getRecentLogs(300)
        .then((entries) => {
          if (!disposed) setLogs(attachStableKeys(entries));
        })
        .catch(() => {});
    }).then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    });

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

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
