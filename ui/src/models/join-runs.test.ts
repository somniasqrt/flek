import { describe, it } from "node:test";
import assert from "node:assert/strict";
import type { Message } from "../api.ts";
import { collapseJoins, historyStart, joinHeads, runExpanded, toggleRun } from "./join-runs.ts";

const msg = (ts: string, subtype: string | null = null, extra: Partial<Message> = {}): Message =>
  ({
    ts, user_id: `U${ts}`, author: null, text: "", subtype, reply_count: 0, repliers: [],
    latest_reply: null, edited: false, hidden_by_limit: false, reactions: null,
    thread_ts: null, files: [], unfurls: [], ...extra,
  }) as Message;
const join = (ts: string, extra: Partial<Message> = {}) => msg(ts, "channel_join", extra);
const base = 1_700_000_000;

describe("collapseJoins", () => {
  it("folds consecutive joins into the first row", () => {
    const list = [msg(`${base}.1`), join(`${base + 1}.1`), join(`${base + 2}.1`), join(`${base + 3}.1`), msg(`${base + 4}.1`)];
    const out = collapseJoins(list);
    assert.deepEqual(out.map((m) => m.ts), [`${base}.1`, `${base + 1}.1`, `${base + 4}.1`]);
    assert.deepEqual(out[1].joins?.map((m) => m.ts), [`${base + 1}.1`, `${base + 2}.1`, `${base + 3}.1`]);
    assert.equal(joinHeads(out).get(`${base + 3}.1`), `${base + 1}.1`);
  });

  it("leaves a lone join and joins with replies or reactions alone", () => {
    assert.equal(collapseJoins([join(`${base}.1`), msg(`${base + 1}.1`)])[0].joins, undefined);
    const out = collapseJoins([join(`${base}.1`), join(`${base + 1}.1`, { reactions: "wave:1" }), join(`${base + 2}.1`)]);
    assert.equal(out.every((m) => !m.joins), true);
  });

  it("splits a run at a break and across days", () => {
    const out = collapseJoins([join(`${base}.1`), join(`${base + 1}.1`), join(`${base + 2}.1`), join(`${base + 3}.1`)], new Set([`${base + 2}.1`]));
    assert.deepEqual(out.map((m) => m.joins?.length), [2, 2]);
    const days = collapseJoins([join(`${base}.1`), join(`${base + 86_400 * 2}.1`)]);
    assert.equal(days.length, 2);
  });
});

describe("open runs", () => {
  const a = join(`${base}.1`);
  const b = join(`${base + 1}.1`);
  const c = join(`${base + 2}.1`);

  it("keeps the same item when an unrelated message arrives", () => {
    const before = collapseJoins([a, b]);
    const after = collapseJoins([a, b, msg(`${base + 3}.1`)], new Set(), before);
    assert.equal(after[0], before[0]);
  });

  it("builds a new item when the run changes", () => {
    const before = collapseJoins([a, b]);
    assert.equal(collapseJoins([a, b, c], new Set(), before)[0].joins?.length, 3);
    assert.notEqual(collapseJoins([a, { ...b }], new Set(), before)[0], before[0]);
  });

  it("stays open when the run grows at either end, and closes whole", () => {
    const open = toggleRun(new Set(), [b, c]);
    assert.equal(runExpanded(open, [a, b, c]), true);
    assert.equal(runExpanded(open, [b, c, join(`${base + 3}.1`)]), true);
    assert.equal(toggleRun(open, [a, b, c]).size, 0);
  });
});

describe("historyStart", () => {
  const now = (base + 100 * 86_400) * 1000;
  it("marks the first message newer than 90 days after older ones", () => {
    const list = [msg(`${base}.1`), msg(`${base + 5 * 86_400}.1`), msg(`${base + 50 * 86_400}.1`)];
    assert.equal(historyStart(list, now), `${base + 50 * 86_400}.1`);
  });
  it("draws nothing when everything is on one side", () => {
    assert.equal(historyStart([msg(`${base + 50 * 86_400}.1`)], now), null);
    assert.equal(historyStart([msg(`${base}.1`)], now), null);
  });
});
