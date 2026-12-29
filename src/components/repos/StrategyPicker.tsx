import { Plus, X } from "lucide-react";
import { useState } from "react";
import type { CommitStrategy } from "@/api/types";
import { normalizeScheduleSlot, normalizeScheduleSlots } from "./repoFormSchema";

interface StrategyOption {
  value: CommitStrategy;
  title: string;
  summary: string;
  cadence: string;
}

const STRATEGY_OPTIONS: StrategyOption[] = [
  {
    value: "session",
    title: "停笔打包",
    summary: "停笔静默、达到最长会话或锁屏/关机时汇总提交 1 次",
    cadence: "日均 2 ~ 4 条 · 默认推荐",
  },
  {
    value: "scheduled",
    title: "定点打卡",
    summary: "仅在设定的 HH:MM 时刻与关机前统一汇总提交",
    cadence: "日均 1 ~ 3 条 · 节奏规矩",
  },
  {
    value: "assist",
    title: "只拉推不代提交",
    summary: "绝不自动 commit，只自动拉取远端并推送手动提交",
    cadence: "完全手动掌控 Commit",
  },
];

const QUICK_SLOTS = ["12:00", "18:00", "23:00"];

interface StrategyPickerProps {
  strategy: CommitStrategy;
  idleCommitMinutes: number;
  maxSessionMinutes: number;
  scheduleTimes: string[];
  remindDirtyMinutes: number;
  onStrategyChange: (strategy: CommitStrategy) => void;
  onIdleCommitChange: (minutes: number) => void;
  onMaxSessionChange: (minutes: number) => void;
  onScheduleTimesChange: (slots: string[]) => void;
  onRemindDirtyChange: (minutes: number) => void;
}

export function StrategyPicker({
  strategy,
  idleCommitMinutes,
  maxSessionMinutes,
  scheduleTimes,
  remindDirtyMinutes,
  onStrategyChange,
  onIdleCommitChange,
  onMaxSessionChange,
  onScheduleTimesChange,
  onRemindDirtyChange,
}: StrategyPickerProps) {
  const [slotInput, setSlotInput] = useState("18:00");
  const [slotError, setSlotError] = useState<string | null>(null);

  const addSlot = (raw: string) => {
    const normalized = normalizeScheduleSlot(raw);
    if (!normalized) {
      setSlotError("请输入有效的 24 小时制时刻（如 09:30 或 23:00）");
      return;
    }
    const existing = normalizeScheduleSlots(scheduleTimes);
    if (existing.includes(normalized)) {
      setSlotError(`时刻 ${normalized} 已存在`);
      return;
    }
    onScheduleTimesChange([...existing, normalized].sort());
    setSlotError(null);
  };

  const removeSlot = (slot: string) => {
    onScheduleTimesChange(scheduleTimes.filter((item) => item !== slot));
  };

  return (
    <div className="space-y-3.5">
      <fieldset className="grid grid-cols-3 gap-2.5 border-0 p-0">
        <legend className="sr-only">提交策略</legend>
        {STRATEGY_OPTIONS.map((option) => {
          const active = strategy === option.value;
          return (
            <label
              key={option.value}
              className={`flex flex-col items-start rounded-lg border p-3 text-left cursor-pointer transition-[background-color,border-color] duration-150 focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-accent ${
                active
                  ? "border-accent bg-accent-soft"
                  : "border-border bg-surface hover:bg-surface-hover"
              }`}
            >
              <input
                type="radio"
                name="commit-strategy"
                value={option.value}
                checked={active}
                onChange={() => onStrategyChange(option.value)}
                className="sr-only"
              />
              <span
                className={`text-[14px] font-semibold ${active ? "text-accent-ink" : "text-ink"}`}
              >
                {option.title}
              </span>
              <span className="mt-1 text-[12.5px] leading-snug text-ink-secondary">
                {option.summary}
              </span>
              <span className="mt-2 text-[12px] text-ink-muted">{option.cadence}</span>
            </label>
          );
        })}
      </fieldset>

      <div className="rounded-lg bg-surface-subtle p-3.5">
        {strategy === "session" ? (
          <div className="grid grid-cols-2 gap-4">
            <label className="block">
              <span className="text-[13px] font-medium text-ink">停笔静默提交（分钟）</span>
              <input
                type="number"
                min={1}
                max={1440}
                step={1}
                value={Number.isFinite(idleCommitMinutes) ? idleCommitMinutes : ""}
                onChange={(e) =>
                  onIdleCommitChange(e.target.value === "" ? Number.NaN : Number(e.target.value))
                }
                className="mt-1.5 h-9 w-full rounded-md border border-border bg-surface px-3 text-[13.5px] text-ink tabular-nums focus:border-accent focus:outline-none"
              />
              <span className="mt-1 block text-[12px] text-ink-muted">
                停止编辑达到该时长后自动汇总提交（建议 20 ~ 30）
              </span>
            </label>
            <label className="block">
              <span className="text-[13px] font-medium text-ink">最长会话上限（分钟）</span>
              <input
                type="number"
                min={1}
                max={10080}
                step={1}
                value={Number.isFinite(maxSessionMinutes) ? maxSessionMinutes : ""}
                onChange={(e) =>
                  onMaxSessionChange(e.target.value === "" ? Number.NaN : Number(e.target.value))
                }
                className="mt-1.5 h-9 w-full rounded-md border border-border bg-surface px-3 text-[13.5px] text-ink tabular-nums focus:border-accent focus:outline-none"
              />
              <span className="mt-1 block text-[12px] text-ink-muted">
                连续写作满该时长强制落盘一次，避免单次积压过多
              </span>
            </label>
          </div>
        ) : null}

        {strategy === "scheduled" ? (
          <div className="space-y-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-[13px] font-medium text-ink">每日定时打卡时刻（HH:MM）</span>
              <div className="flex items-center gap-1.5">
                {QUICK_SLOTS.map((preset) => (
                  <button
                    key={preset}
                    type="button"
                    onClick={() => addSlot(preset)}
                    disabled={scheduleTimes.includes(preset)}
                    className="rounded-md border border-border bg-surface px-2 py-0.5 text-[12px] text-ink-secondary hover:bg-surface-hover disabled:opacity-40 cursor-pointer disabled:cursor-not-allowed"
                  >
                    + {preset}
                  </button>
                ))}
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              {scheduleTimes.length === 0 ? (
                <span className="text-[13px] text-ink-muted">请至少添加一个打卡时刻</span>
              ) : (
                scheduleTimes.map((slot, idx) => (
                  <span
                    key={`${slot}-${idx}`}
                    className="inline-flex items-center gap-1.5 rounded-md border border-border bg-surface px-2.5 py-1 font-mono text-[13px] text-ink"
                  >
                    {slot}
                    <button
                      type="button"
                      onClick={() => removeSlot(slot)}
                      aria-label={`移除时刻 ${slot}`}
                      className="text-ink-muted hover:text-status-danger cursor-pointer"
                    >
                      <X className="h-3.5 w-3.5" />
                    </button>
                  </span>
                ))
              )}
            </div>

            <div className="flex items-center gap-2">
              <input
                type="time"
                aria-label="选择打卡时刻"
                value={slotInput}
                onChange={(e) => {
                  setSlotInput(e.target.value);
                  setSlotError(null);
                }}
                className="h-9 rounded-md border border-border bg-surface px-2.5 font-mono text-[13px] text-ink focus:border-accent focus:outline-none"
              />
              <button
                type="button"
                onClick={() => addSlot(slotInput)}
                className="inline-flex h-9 items-center gap-1 rounded-md border border-border bg-surface px-3 text-[13px] font-medium text-ink hover:bg-surface-hover cursor-pointer"
              >
                <Plus className="h-3.5 w-3.5" />
                添加时刻
              </button>
            </div>
            {slotError ? <p className="text-[12.5px] text-status-danger">{slotError}</p> : null}
          </div>
        ) : null}

        {strategy === "assist" ? (
          <label className="block max-w-sm">
            <span className="text-[13px] font-medium text-ink">未提交改动提醒阈值（分钟）</span>
            <input
              type="number"
              min={1}
              max={10080}
              step={1}
              value={Number.isFinite(remindDirtyMinutes) ? remindDirtyMinutes : ""}
              onChange={(e) =>
                onRemindDirtyChange(e.target.value === "" ? Number.NaN : Number(e.target.value))
              }
              className="mt-1.5 h-9 w-full rounded-md border border-border bg-surface px-3 text-[13.5px] text-ink tabular-nums focus:border-accent focus:outline-none"
            />
            <span className="mt-1 block text-[12px] text-ink-muted">
              检测到未提交改动持续超过此时长时，在状态中提示手动提交
            </span>
          </label>
        ) : null}
      </div>
    </div>
  );
}
