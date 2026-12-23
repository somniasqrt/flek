import test from "node:test";
import { isListed } from "./conversation-model.ts";
import assert from "node:assert/strict";
import {
  firstUnread,
  conversationActions,
  conversationMenuPosition,
  conversationStarLabel,
  hasUnread,
  sidebarBadge,
} from "./conversation-model.ts";

test("New divider uses the opening marker and crosses day/page boundaries", () => {
  const messages = [{ ts: "100.000001" }, { ts: "100.000002" }, { ts: "101.000001" }];
  const snapshot = "100.000001";
  assert.equal(firstUnread(messages, snapshot), "100.000002");
  assert.equal(firstUnread(messages, "101.000001"), null);
  assert.equal(firstUnread(messages, null), null);
  assert.equal(firstUnread([], snapshot), null);
});

test("channel and DM utilities", () => {
  assert.equal(conversationActions("public_channel").dismiss, "Leave channel");
  assert.equal(conversationActions("private_channel").details, "Channel details");
  for (const kind of ["im", "mpim"]) {
    assert.equal(conversationActions(kind).channel, false);
    assert.equal(conversationActions(kind).dismiss, "Close conversation");
  }
});

test("muted conversations never contribute unread badges", () => {
  assert.equal(hasUnread({ unread: 4, notification: "muted" }), false);
  assert.equal(hasUnread({ unread: 4, notification: "mentions" }), true);
  assert.equal(hasUnread({ unread: null }), false);
});

test("sidebarBadge shows unreads for DMs and mentions for channels (including muted)", () => {
  assert.equal(sidebarBadge({ kind: "im", unread: 3, mentions: 0 }), 3);
  assert.equal(sidebarBadge({ kind: "mpim", unread: 2, mentions: 1 }), 2);
  assert.equal(sidebarBadge({ kind: "im", unread: 3, mentions: 1, notification: "muted" }), null);
  assert.equal(sidebarBadge({ kind: "public_channel", unread: 5, mentions: 2 }), 2);
  assert.equal(
    sidebarBadge({ kind: "private_channel", unread: 0, mentions: 1, notification: "muted" }),
    1,
  );
  assert.equal(sidebarBadge({ kind: "public_channel", unread: 5, mentions: 0 }), null);
  assert.equal(sidebarBadge({ kind: "public_channel", unread: null, mentions: null }), null);
  assert.equal(sidebarBadge({ kind: "im", unread: null, mentions: null }), null);
});

test("header star label names channels and other conversations", () => {
  assert.equal(conversationStarLabel({ kind: "public_channel" }), "Star channel");
  assert.equal(conversationStarLabel({ kind: "private_channel", starred: true }), "Unstar channel");
  assert.equal(conversationStarLabel({ kind: "im" }), "Star conversation");
  assert.equal(conversationStarLabel({ kind: "mpim", starred: true }), "Unstar conversation");
});

test("header menus hang from their right edge and stay inside the window", () => {
  // Header: right edge under the kebab.
  assert.deepEqual(conversationMenuPosition(900, 50, 240, 300, 1000, 800, true), { left: 660, top: 50 });
  // Sidebar: left edge at the pointer.
  assert.deepEqual(conversationMenuPosition(100, 50, 240, 300, 1000, 800, false), { left: 100, top: 50 });
  // Clamped at every edge with an 8px margin.
  assert.deepEqual(conversationMenuPosition(100, 50, 240, 300, 1000, 800, true), { left: 8, top: 50 });
  assert.deepEqual(conversationMenuPosition(990, 700, 240, 300, 1000, 800, false), { left: 752, top: 492 });
  assert.deepEqual(conversationMenuPosition(-5, -5, 240, 300, 1000, 800, false), { left: 8, top: 8 });
});

test("a never-used DM is listed only while open or starred", () => {
  const dm = { id: "D1", empty: true };
  assert.equal(isListed(dm, null), false);
  assert.equal(isListed(dm, "D2"), false);
  assert.equal(isListed(dm, "D1"), true);
  assert.equal(isListed({ ...dm, starred: true }, null), true);
  assert.equal(isListed({ id: "D1", empty: false }, null), true);
  assert.equal(isListed({ id: "D1" }, null), true);
});
