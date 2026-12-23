import { memo, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import type { RefObject } from "react";
import { Search } from "lucide-react";
import { outputModes } from "../modes";
import type { HistoryItem, InsertionOutcome, OutputMode, Tone } from "../types";
import { formatDuration } from "../types";
import { ConfirmButton } from "../ui";

const PAGE = 50;
const outcomes: Record<InsertionOutcome, { label: string; tone: Tone }> = {
  inserted: { label: "Pasted", tone: "good" },
  copied_only: { label: "Copied", tone: "neutral" },
  failed: { label: "Not pasted", tone: "bad" },
  cancelled: { label: "Only saved", tone: "neutral" },
};
const timeFormat = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const dayFormat = new Intl.DateTimeFormat(undefined, { weekday: "long", day: "numeric", month: "long" });

function dayLabel(date: Date) {
  const daysAgo = Math.round((new Date().setHours(0, 0, 0, 0) - new Date(date).setHours(0, 0, 0, 0)) / 86_400_000);
  return daysAgo === 0 ? "Today" : daysAgo === 1 ? "Yesterday" : dayFormat.format(date);
}

type Actions = {
  onCopy: (text: string) => void;
  onPaste: (text: string) => void;
  onEdit: (id: string, text: string) => Promise<boolean>;
  onRewrite: (id: string, mode: OutputMode) => Promise<boolean>;
  onDelete: (id: string) => void;
};

function EntryDetail({ entry, busy, defaultMode, actions }: { entry: HistoryItem; busy: boolean; defaultMode: OutputMode; actions: RefObject<Actions> }) {
  const [draft, setDraft] = useState<string | null>(null);
  const [showRaw, setShowRaw] = useState(false);
  const [mode, setMode] = useState(defaultMode);
  const [working, setWorking] = useState(false);
  const raw = entry.raw_transcript.trim();
  const error = entry.insertion_report.error || entry.error;

  async function run(task: Promise<boolean>) {
    setWorking(true);
    const done = await task;
    setWorking(false);
    return done;
  }
  async function saveDraft() {
    if (draft?.trim() && (await run(actions.current.onEdit(entry.id, draft)))) setDraft(null);
  }

  if (draft !== null) {
    return (
      <div className="entry-detail">
        <textarea aria-label="Edit text" autoFocus rows={4} value={draft} onChange={(event) => setDraft(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Escape") setDraft(null);
            if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) void saveDraft();
          }} />
        <div className="actions">
          <button type="button" className="primary-action" disabled={working || !draft.trim()} onClick={() => void saveDraft()}>Save</button>
          <button type="button" className="ghost-button" onClick={() => setDraft(null)}>Cancel</button>
        </div>
      </div>
    );
  }

  return (
    <div className="entry-detail">
      <p className="entry-full">{entry.final_transcript}</p>
      {showRaw && <div className="entry-raw"><h3>What was heard</h3><p>{raw}</p></div>}
      {error && <details><summary>{entry.insertion_report.outcome === "failed" ? "Why it was not pasted" : "Show the exact error"}</summary><p className="mono">{error}</p></details>}
      <div className="actions">
        <button type="button" className="secondary-action" disabled={busy} onClick={() => actions.current.onCopy(entry.final_transcript)}>Copy</button>
        <button type="button" className="secondary-action" disabled={busy} title="Goes back to the app you were using and pastes there" onClick={() => actions.current.onPaste(entry.final_transcript)}>Paste again</button>
        <button type="button" className="ghost-button" onClick={() => setDraft(entry.final_transcript)}>Edit</button>
        {raw !== entry.final_transcript.trim() && (
          <button type="button" className="ghost-button" aria-expanded={showRaw} onClick={() => setShowRaw(!showRaw)}>{showRaw ? "Hide original" : "Show original"}</button>
        )}
        <ConfirmButton label="Delete" question="Delete this one?" confirmLabel="Delete" onConfirm={() => actions.current.onDelete(entry.id)} />
      </div>
      <div className="rewrite">
        <label>Rewrite as{" "}
          <select value={mode} onChange={(event) => setMode(event.target.value as OutputMode)}>
            {outputModes.map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}
          </select>
        </label>
        <button type="button" className="secondary-action" disabled={working} onClick={() => void run(actions.current.onRewrite(entry.id, mode))}>Rewrite</button>
        <span className="entry-length">{formatDuration(entry.duration_ms)}</span>
      </div>
    </div>
  );
}

type EntryProps = {
  entry: HistoryItem; day: string | null; open: boolean; busy: boolean; defaultMode: OutputMode;
  actions: RefObject<Actions>; onToggle: (id: string) => void;
};

const Entry = memo(function Entry({ entry, day, open, busy, defaultMode, actions, onToggle }: EntryProps) {
  const outcome = outcomes[entry.insertion_report.outcome];
  return (
    <li>
      {day && <h2 className="day">{day}</h2>}
      <article className={`entry ${open ? "is-open" : ""}`}>
        <button type="button" className="entry-summary" aria-expanded={open} onClick={() => onToggle(entry.id)}>
          <span className="entry-time">{timeFormat.format(new Date(entry.created_at))}</span>
          <span className="entry-text">{open ? "" : entry.final_transcript}</span>
          <span className={`entry-outcome tone-${outcome.tone}`}>{outcome.label}</span>
        </button>
        {open && <EntryDetail entry={entry} busy={busy} defaultMode={defaultMode} actions={actions} />}
      </article>
    </li>
  );
}, (before, after) =>
  // Every refresh rebuilds the history objects, so compare what is shown rather than identity.
  before.entry.id === after.entry.id &&
  before.entry.final_transcript === after.entry.final_transcript &&
  before.entry.insertion_report.outcome === after.entry.insertion_report.outcome &&
  before.day === after.day && before.open === after.open && before.onToggle === after.onToggle &&
  (!after.open || (before.busy === after.busy && before.defaultMode === after.defaultMode)));

export function HistoryView({ history, enabled, busy, defaultMode, onEnable, onClear, onExport, ...rowActions }: Actions & {
  history: HistoryItem[];
  enabled: boolean;
  busy: boolean;
  defaultMode: OutputMode;
  onEnable: () => void;
  onClear: () => void;
  onExport: (format: "markdown" | "json") => void;
}) {
  const [query, setQuery] = useState("");
  const [openId, setOpenId] = useState<string | null>(null);
  const [limit, setLimit] = useState(PAGE);
  const actions = useRef<Actions>(rowActions);
  useEffect(() => { actions.current = rowActions; });
  const more = useRef<HTMLButtonElement>(null);
  const needle = useDeferredValue(query).trim().toLowerCase();
  const matches = useMemo(
    () => (needle ? history.filter((entry) => `${entry.final_transcript}\n${entry.raw_transcript}`.toLowerCase().includes(needle)) : history),
    [history, needle],
  );
  const toggle = useRef((id: string) => setOpenId((current) => (current === id ? null : id))).current;

  useEffect(() => setLimit(PAGE), [needle]);
  useEffect(() => {
    if (!more.current || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(([hit]) => hit.isIntersecting && setLimit((current) => current + PAGE), { rootMargin: "600px" });
    observer.observe(more.current);
    return () => observer.disconnect();
  }, [limit, matches.length]);

  const days = matches.slice(0, limit).map((entry) => dayLabel(new Date(entry.created_at)));

  return (
    <section className="view history-view">
      <div className="view-head">
        <h1>History</h1>
        {history.length > 0 && (
          <div className="actions">
            <button type="button" className="ghost-button" onClick={() => onExport("markdown")}>Export as text</button>
            <button type="button" className="ghost-button" onClick={() => onExport("json")}>Export as JSON</button>
            <ConfirmButton label="Delete all" question={`Delete all ${history.length}?`} confirmLabel="Delete all" onConfirm={onClear} />
          </div>
        )}
      </div>

      {!enabled && (
        <div className="notice">
          <p>History is off, so new dictations are not kept.</p>
          <button type="button" className="secondary-action" onClick={onEnable}>Turn on history</button>
        </div>
      )}

      {history.length > 0 && (
        <label className="search">
          <Search size={16} aria-hidden="true" />
          <input type="search" aria-label="Search history" placeholder="Search your words" value={query} onChange={(event) => setQuery(event.target.value)} />
          <span role="status">{needle ? `${matches.length} found` : ""}</span>
        </label>
      )}

      {matches.length === 0
        ? (needle || enabled) && <p className="empty">{needle ? "Nothing matches that search." : "Nothing here yet. Your next dictation will show up in this list."}</p>
        : (
          <ol className="entries">
            {matches.slice(0, limit).map((entry, index) => (
              <Entry key={entry.id} entry={entry} day={days[index] === days[index - 1] ? null : days[index]} open={openId === entry.id}
                busy={busy} defaultMode={defaultMode} actions={actions} onToggle={toggle} />
            ))}
          </ol>
        )}
      {matches.length > limit && <button ref={more} type="button" className="ghost-button" onClick={() => setLimit(limit + PAGE)}>Show more</button>}
    </section>
  );
}
