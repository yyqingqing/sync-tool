import { Plus, X } from "lucide-react";
import { useState } from "react";
import type { SafetyConfig } from "@/api/types";
import { Button } from "@/components/ui/Button";

interface SafetySectionProps {
  safety: SafetyConfig;
  defaultPatterns: string[];
  onUpdate: (patch: Partial<SafetyConfig>) => void;
}

export function SafetySection({ safety, defaultPatterns, onUpdate }: SafetySectionProps) {
  const [patternInput, setPatternInput] = useState("");
  const [patternError, setPatternError] = useState<string | null>(null);

  const addPattern = () => {
    const trimmed = patternInput.trim();
    if (!trimmed) return;
    if (trimmed === "*") {
      setPatternError("不能添加通配符 “*”，否则将忽略全部文件监听");
      return;
    }
    const lower = trimmed.toLowerCase();
    if (safety.ignore_patterns.some((item) => item.trim().toLowerCase() === lower)) {
      setPatternError(`忽略规则 “${trimmed}” 已存在`);
      return;
    }
    onUpdate({ ignore_patterns: [...safety.ignore_patterns, trimmed] });
    setPatternInput("");
    setPatternError(null);
  };

  const removePattern = (target: string) => {
    onUpdate({
      ignore_patterns: safety.ignore_patterns.filter((item) => item !== target),
    });
  };

  return (
    <section className="rounded-xl border border-border bg-surface p-5">
      <h2 className="text-[15.5px] font-semibold text-ink">安全熔断与文件监听忽略</h2>
      <div className="mt-4 grid grid-cols-2 gap-4">
        <label className="block">
          <span className="text-[13px] font-medium text-ink">单文件大小熔断阈值（MB）</span>
          <input
            type="number"
            min={1}
            max={10240}
            step={1}
            value={Number.isFinite(safety.max_file_size_mb) ? safety.max_file_size_mb : ""}
            onChange={(e) =>
              onUpdate({
                max_file_size_mb: e.target.value === "" ? Number.NaN : Number(e.target.value),
              })
            }
            className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 text-[13.5px] text-ink tabular-nums focus:border-accent focus:outline-none"
          />
          <span className="mt-1 block text-[12px] text-ink-muted">
            超过该体积的大文件将触发安全熔断并暂停自动提交
          </span>
        </label>

        <label className="block">
          <span className="text-[13px] font-medium text-ink">单次最大删除文件数</span>
          <input
            type="number"
            min={0}
            max={100000}
            step={1}
            value={
              Number.isFinite(safety.max_delete_count_per_commit)
                ? safety.max_delete_count_per_commit
                : ""
            }
            onChange={(e) =>
              onUpdate({
                max_delete_count_per_commit:
                  e.target.value === "" ? Number.NaN : Number(e.target.value),
              })
            }
            className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 text-[13.5px] text-ink tabular-nums focus:border-accent focus:outline-none"
          />
          <span className="mt-1 block text-[12px] text-ink-muted">
            防止误删整个目录被直接同步推送至远端
          </span>
        </label>
      </div>

      <div className="mt-4 border-t border-border pt-4">
        <div className="flex items-center justify-between gap-2">
          <span className="text-[13px] font-medium text-ink">文件监听忽略规则</span>
          <button
            type="button"
            onClick={() => onUpdate({ ignore_patterns: [...defaultPatterns] })}
            className="text-[12.5px] text-accent hover:underline cursor-pointer"
          >
            恢复默认规则
          </button>
        </div>

        <div className="mt-2 flex flex-wrap gap-2">
          {safety.ignore_patterns.map((pattern, idx) => (
            <span
              key={`${pattern}-${idx}`}
              className="inline-flex items-center gap-1.5 rounded-md border border-border bg-surface-subtle px-2.5 py-1 font-mono text-[12.5px] text-ink"
            >
              {pattern}
              <button
                type="button"
                onClick={() => removePattern(pattern)}
                aria-label={`移除忽略规则 ${pattern}`}
                className="text-ink-muted hover:text-status-danger cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </span>
          ))}
        </div>

        <div className="mt-3 flex items-center gap-2">
          <input
            type="text"
            aria-label="新增文件监听忽略规则"
            value={patternInput}
            placeholder="输入文件或通配模式（如 *.bak、node_modules）"
            onChange={(e) => {
              setPatternInput(e.target.value);
              setPatternError(null);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                addPattern();
              }
            }}
            className="h-9 max-w-sm flex-1 rounded-lg border border-border bg-surface px-3 font-mono text-[13px] text-ink focus:border-accent focus:outline-none"
          />
          <Button variant="secondary" size="sm" onClick={addPattern}>
            <Plus className="h-3.5 w-3.5" />
            <span>添加规则</span>
          </Button>
        </div>
        {patternError ? (
          <p className="mt-1.5 text-[12.5px] text-status-danger">{patternError}</p>
        ) : null}
      </div>
    </section>
  );
}
