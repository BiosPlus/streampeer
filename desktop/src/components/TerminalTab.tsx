import { type FormEvent, type KeyboardEvent, useEffect, useRef, useState } from "react";
import { ArrowDownToLine, Check, Copy, CornerDownLeft, Terminal as TerminalIcon, Trash2 } from "lucide-react";
import type { LogEntry, LogSource } from "@/types";

interface TerminalTabProps {
  logs: LogEntry[];
  onClearLogs: () => void;
  onRunCommand: (command: string) => Promise<void>;
}

type SourceFilter = "all" | LogSource;

const SOURCE_FILTERS: ReadonlyArray<{ id: SourceFilter; label: string }> = [
  { id: "all", label: "All" },
  { id: "host", label: "host" },
  { id: "cloudflared", label: "cloudflared" },
  { id: "ffmpeg", label: "ffmpeg" },
  { id: "yt-dlp", label: "yt-dlp" },
  { id: "screencast", label: "screencast" },
];

const SOURCE_COLORS: Record<LogSource, string> = {
  host: "text-emerald-400",
  cloudflared: "text-amber-400",
  ffmpeg: "text-sky-400",
  "yt-dlp": "text-violet-400",
  screencast: "text-cyan-400",
};

const QUICK_COMMANDS = ["help", "status", "invite", "env", "stop", "clear"] as const;

export function TerminalTab({
  logs,
  onClearLogs,
  onRunCommand,
}: TerminalTabProps) {
  const [filter, setFilter] = useState<SourceFilter>("all");
  const [autoScroll, setAutoScroll] = useState(true);
  const [commandInput, setCommandInput] = useState("");
  const [history, setHistory] = useState<string[]>([]);
  const [historyIndex, setHistoryIndex] = useState<number>(-1);
  const [isExecuting, setIsExecuting] = useState(false);
  const [copiedLogs, setCopiedLogs] = useState(false);

  const logViewportRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const visibleLogs =
    filter === "all" ? logs : logs.filter((entry) => entry.source === filter);

  const handleCopyLogs = async () => {
    if (visibleLogs.length === 0) return;
    const text = visibleLogs
      .map((entry) => {
        const lvl = entry.level !== "info" ? ` [${entry.level.toUpperCase()}]` : "";
        return `[${entry.time}] [${entry.source}]${lvl} ${entry.message}`;
      })
      .join("\n");
    try {
      await navigator.clipboard.writeText(text);
      setCopiedLogs(true);
      window.setTimeout(() => setCopiedLogs(false), 1800);
    } catch {
      // Fallback for WebKitGTK clipboard restrictions
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      document.body.removeChild(ta);
      setCopiedLogs(true);
      window.setTimeout(() => setCopiedLogs(false), 1800);
    }
  };

  useEffect(() => {
    if (!autoScroll) return;
    const el = logViewportRef.current;
    if (el) {
      el.scrollTop = el.scrollHeight;
    }
  }, [visibleLogs.length, autoScroll]);

  const submitCommand = async (raw: string) => {
    const trimmed = raw.trim();
    if (!trimmed || isExecuting) return;

    setHistory((prev) => [trimmed, ...prev.filter((item) => item !== trimmed)].slice(0, 50));
    setHistoryIndex(-1);
    setCommandInput("");

    if (trimmed === "clear") {
      onClearLogs();
      return;
    }

    setIsExecuting(true);
    try {
      await onRunCommand(trimmed);
    } finally {
      setIsExecuting(false);
      inputRef.current?.focus();
    }
  };

  const handleFormSubmit = (e: FormEvent) => {
    e.preventDefault();
    void submitCommand(commandInput);
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "ArrowUp") {
      if (history.length === 0) return;
      e.preventDefault();
      const nextIdx = Math.min(historyIndex + 1, history.length - 1);
      setHistoryIndex(nextIdx);
      const item = history[nextIdx];
      if (item !== undefined) setCommandInput(item);
    } else if (e.key === "ArrowDown") {
      if (historyIndex <= 0) {
        setHistoryIndex(-1);
        setCommandInput("");
        return;
      }
      e.preventDefault();
      const nextIdx = historyIndex - 1;
      setHistoryIndex(nextIdx);
      const item = history[nextIdx];
      if (item !== undefined) setCommandInput(item);
    }
  };

  return (
    <section
      aria-labelledby="terminal-heading"
      className="flex h-[calc(100vh-12.5rem)] min-h-[440px] flex-col overflow-hidden rounded-xl border border-border/90 bg-zinc-950 shadow-lg"
    >
      {/* Terminal Top Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border/80 bg-zinc-900/90 px-4 py-2.5">
        <div className="flex items-center gap-2">
          <TerminalIcon className="h-4 w-4 text-emerald-400" aria-hidden="true" />
          <h2
            id="terminal-heading"
            className="font-mono text-xs font-semibold text-zinc-200"
          >
            streampeer-host-console
          </h2>
          <span className="rounded bg-zinc-800 px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
            {visibleLogs.length} lines
          </span>
        </div>

        {/* Source Filter Pills */}
        <div className="flex flex-wrap items-center gap-1.5">
          {SOURCE_FILTERS.map((item) => {
            const active = filter === item.id;
            return (
              <button
                key={item.id}
                type="button"
                aria-pressed={active}
                onClick={() => setFilter(item.id)}
                className={`rounded-md px-2 py-1 font-mono text-[11px] transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-500/50 ${
                  active
                    ? "bg-emerald-500/20 text-emerald-300 ring-1 ring-emerald-500/40"
                    : "bg-zinc-800/80 text-zinc-400 hover:bg-zinc-800 hover:text-zinc-200"
                }`}
              >
                {item.label}
              </button>
            );
          })}

          <div className="mx-1 h-4 w-px bg-border" aria-hidden="true" />

          <button
            type="button"
            aria-pressed={autoScroll}
            onClick={() => setAutoScroll((v) => !v)}
            className={`inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] transition ${
              autoScroll
                ? "bg-zinc-800 text-emerald-300"
                : "bg-zinc-900 text-zinc-400 hover:text-zinc-200"
            }`}
          >
            <ArrowDownToLine className="h-3 w-3" aria-hidden="true" />
            Follow
          </button>

          <button
            type="button"
            onClick={() => void handleCopyLogs()}
            disabled={visibleLogs.length === 0}
            className="inline-flex items-center gap-1 rounded-md bg-zinc-800/90 px-2 py-1 text-[11px] text-zinc-300 transition hover:bg-zinc-700 hover:text-white disabled:cursor-not-allowed disabled:opacity-40"
          >
            {copiedLogs ? (
              <Check className="h-3 w-3 text-emerald-400" aria-hidden="true" />
            ) : (
              <Copy className="h-3 w-3" aria-hidden="true" />
            )}
            {copiedLogs ? "Copied" : "Copy Logs"}
          </button>

          <button
            type="button"
            onClick={onClearLogs}
            className="inline-flex items-center gap-1 rounded-md bg-zinc-800/90 px-2 py-1 text-[11px] text-zinc-300 transition hover:bg-zinc-700 hover:text-white"
          >
            <Trash2 className="h-3 w-3" aria-hidden="true" />
            Clear
          </button>
        </div>
      </div>

      {/* Scrollable Monospace Output */}
      <div
        ref={logViewportRef}
        role="log"
        aria-live="polite"
        aria-relevant="additions"
        onClick={() => inputRef.current?.focus()}
        className="flex-1 overflow-y-auto px-4 py-3 font-mono text-xs leading-relaxed"
      >
        {visibleLogs.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center text-center text-zinc-500">
            <p>No log entries{filter !== "all" ? ` for "${filter}"` : ""}.</p>
            <p className="mt-1 text-[11px]">
              Type <code className="text-emerald-400">help</code> below or start a broadcast.
            </p>
          </div>
        ) : (
          <div className="space-y-1">
            {visibleLogs.map((entry, idx) => {
              const levelClass =
                entry.level === "error"
                  ? "text-red-400"
                  : entry.level === "warn"
                    ? "text-amber-300"
                    : "text-zinc-200";
              return (
                <div
                  key={`${entry.time}-${entry.source}-${idx}`}
                  className="flex items-start gap-2.5 break-words rounded px-1 py-0.5 hover:bg-zinc-900/60"
                >
                  <span className="shrink-0 text-zinc-500 select-none">
                    [{entry.time}]
                  </span>
                  <span
                    className={`w-22 shrink-0 font-semibold ${SOURCE_COLORS[entry.source]}`}
                  >
                    [{entry.source}]
                  </span>
                  {entry.level !== "info" && (
                    <span
                      className={`shrink-0 rounded px-1 text-[10px] font-semibold uppercase ${
                        entry.level === "error"
                          ? "bg-red-500/15 text-red-400"
                          : "bg-amber-500/15 text-amber-300"
                      }`}
                    >
                      {entry.level}
                    </span>
                  )}
                  <span className={`min-w-0 flex-1 whitespace-pre-wrap ${levelClass}`}>
                    {entry.message}
                  </span>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Quick command chips + interactive prompt */}
      <div className="border-t border-border/80 bg-zinc-900/75 px-4 py-2">
        <div className="mb-2 flex flex-wrap items-center gap-1.5 text-[11px]">
          <span className="text-zinc-500">Commands:</span>
          {QUICK_COMMANDS.map((cmd) => (
            <button
              key={cmd}
              type="button"
              onClick={() => void submitCommand(cmd)}
              className="rounded border border-border/80 bg-zinc-950 px-2 py-0.5 font-mono text-[11px] text-zinc-300 transition hover:border-emerald-500/50 hover:text-emerald-300"
            >
              {cmd}
            </button>
          ))}
          <span className="ml-auto hidden font-mono text-[10px] text-zinc-500 sm:inline">
            ↑/↓ history · yt &lt;url&gt; [start]
          </span>
        </div>

        <form onSubmit={handleFormSubmit} className="flex items-center gap-2">
          <label
            htmlFor="terminal-cmd-input"
            className="shrink-0 font-mono text-xs font-semibold text-emerald-400"
          >
            streampeer&gt;
          </label>
          <input
            ref={inputRef}
            id="terminal-cmd-input"
            type="text"
            value={commandInput}
            onChange={(e) => setCommandInput(e.target.value)}
            onKeyDown={handleKeyDown}
            disabled={isExecuting}
            placeholder="help | status | invite | env | yt <url> [start] | stop | clear"
            autoComplete="off"
            spellCheck={false}
            className="h-8 flex-1 bg-transparent font-mono text-xs text-zinc-100 placeholder:text-zinc-600 focus:outline-none"
          />
          <button
            type="submit"
            disabled={isExecuting || commandInput.trim().length === 0}
            aria-label="Run terminal command"
            className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-zinc-800 px-2.5 font-mono text-[11px] text-zinc-200 transition hover:bg-zinc-700 disabled:opacity-40"
          >
            <CornerDownLeft className="h-3 w-3" aria-hidden="true" />
            Run
          </button>
        </form>
      </div>
    </section>
  );
}
