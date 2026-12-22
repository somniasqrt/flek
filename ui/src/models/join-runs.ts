import type { Message } from "../api.ts";

// Consecutive "has joined the channel" messages render as one summary row,
// like Slack does after a class or a team gets added at once.

export type TimelineItem = Message & {
  /// Set on the first message of a collapsed run: every join in it, in order.
  joins?: Message[];
};

const JOIN = new Set(["channel_join", "group_join"]);

/// A join that carries nothing else worth showing on its own.
const plainJoin = (m: Message) =>
  JOIN.has(m.subtype ?? "") &&
  !m.pending &&
  !m.reply_count &&
  !m.reactions &&
  !(m.files?.length) &&
  (!m.thread_ts || m.thread_ts === m.ts);

const day = (ts: string) => new Date(parseFloat(ts) * 1000).toDateString();

/// Replaces each run of two or more plain joins from the same day with its
/// first message carrying the whole run in `joins`. A run never spans a ts in
/// `breaks` (the unread and history lines), so that row keeps its divider.
/// Unchanged runs reuse their item from `previous`: the timeline keys rows by
/// reference, so a new object would remount the row on every update.
export function collapseJoins(
  list: Message[],
  breaks: ReadonlySet<string> = new Set(),
  previous: TimelineItem[] = [],
): TimelineItem[] {
  const known = new Map(previous.filter((item) => item.joins).map((item) => [item.ts, item]));
  const out: TimelineItem[] = [];
  let run: Message[] = [];
  const flush = () => {
    const old = run.length > 1 ? known.get(run[0].ts) : undefined;
    if (old && old.joins!.length === run.length && old.joins!.every((m, i) => m === run[i])) out.push(old);
    else if (run.length > 1) out.push({ ...run[0], joins: run });
    else out.push(...run);
    run = [];
  };
  for (const m of list) {
    if (!plainJoin(m)) {
      flush();
      out.push(m);
      continue;
    }
    if (run.length && (breaks.has(m.ts) || day(m.ts) !== day(run[0].ts))) flush();
    run.push(m);
  }
  flush();
  return out;
}

/// Maps every hidden join ts to the ts of the row that shows it.
export function joinHeads(items: TimelineItem[]): Map<string, string> {
  const heads = new Map<string, string>();
  for (const item of items) for (const m of item.joins ?? []) heads.set(m.ts, item.ts);
  return heads;
}

/// A run is expanded when any of its joins is in `expanded`, so it stays open
/// when it grows at either end or scrolls out of the virtual window.
export const runExpanded = (expanded: ReadonlySet<string>, run: Message[]) =>
  run.some((m) => expanded.has(m.ts));

export function toggleRun(expanded: ReadonlySet<string>, run: Message[]): Set<string> {
  const next = new Set(expanded);
  const open = runExpanded(expanded, run);
  for (const m of run) {
    if (open) next.delete(m.ts);
    else next.add(m.ts);
  }
  return next;
}

/// Slack Free hides messages older than this; Flek keeps what it stored.
export const HISTORY_DAYS = 90;

/// The first message still visible in Slack, when older ones are loaded above
/// it: the timeline draws the "History" line there.
export function historyStart(list: Message[], now: number = Date.now()): string | null {
  const cutoff = (now - HISTORY_DAYS * 86_400_000) / 1000;
  const i = list.findIndex((m) => parseFloat(m.ts) >= cutoff);
  return i > 0 ? list[i].ts : null;
}
