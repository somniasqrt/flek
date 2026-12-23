import {
batch,
createEffect,
createMemo,
createSignal,
on,
onCleanup,
onMount
} from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { t } from "../i18n/index";
import {
api,
onChange,
onNotificationOpen,
type Change,
type ConnectionState,
type Conversation,
type DirectMessage,
type Hit,
type Progress,
type Status,
} from "../api";
import { setMe } from "../stores/outbox";
import { adjacentConversation, conversationShortcut } from "../models/switcher";
import { sidebarOrder } from "../models/sidebar-navigation";
import { settings, setPreferencesOpen } from "../stores/settings";
import { locale } from "../i18n/index";
import { isMac } from "../platform";
import { loadPeople } from "../stores/people";
import { directoryChanged, refreshPresence, watchPresence, tickPresence } from "../stores/presence-store";
import { closeProfile, profileUser } from "../stores/profile";
import {
type ConversationMenuTarget
} from "../components/ConversationMenu";
import type { ChannelAction } from "../api";
import { openProfile } from "../stores/profile";
import { readRail, type RailView } from "../models/rail-model";
import { jumpOf, scopeFilter, type Jump, type SearchRequest } from "./Search";
import { hasUnread } from "../models/conversation-model";
import { isViewing } from "../components/Viewer";
import {
DEFAULT_SIDEBAR,
DEFAULT_DETAIL, panelSizes,
readPanelSize,
savePanelSize
} from "../stores/panel-sizes";

type Ready = Extract<Status, { phase: "ready" }>;

const LAST_KEY = "flek.lastConversation";

export function useWorkspace(props: { status: Ready }) {
  // A store reconciled by id: a refresh only touches rows that changed, so
  // the sidebar does not re-render (and flicker) on every sync step.
  setMe(props.status.user_id);
  const [conversations, setConversations] = createStore<Conversation[]>([]);
  const viewKey = `flek.rail.${props.status.team_id}.${props.status.user_id}`;
  const [view, setView] = createSignal<RailView>(readRail(viewKey));
  const [icon, setIcon] = createSignal<string | null>(null);
  const [dms, setDms] = createSignal<DirectMessage[]>([]);
  const [activityBadge, setActivityBadge] = createSignal(0);
  const [revision, setRevision] = createSignal(0);
  const [fileCategory, setFileCategory] = createSignal("all");
  const [switcher, setSwitcher] = createSignal(false);
  const [compose, setCompose] = createSignal(false);
  const [readError, setReadError] = createSignal("");
  const [actionError, setActionError] = createSignal("");
  const [channelNotice, setChannelNotice] = createSignal<"purpose_failed" | "catch_up_failed" | null>(null);
  const [leaving, setLeaving] = createSignal<Conversation | null>(null);
  const [menu, setMenu] = createSignal<ConversationMenuTarget | null>(null);
  const [channelDetails, setChannelDetails] = createSignal<string | null>(null);
  const menuConversation = () => conversations.find((c) => c.id === menu()?.id) ?? (preview()?.id === menu()?.id ? preview() : null);
  const details = (c: Conversation) => {
    if (c.kind === "im" || c.kind === "mpim") {
      const user = c.dm_user_id ?? dms().find((dm) => dm.id === c.id)?.members[0];
      if (user) openProfile(user);
      else setActionError(t("No cached profile for this conversation"));
    } else {
      setThread(null);
      closeProfile();
      setChannelDetails(c.id);
    }
  };
  const chooseView = (next: RailView) => {
    setView(next);
    setBrowsing(false);
    setSearching(null);
    if (next === "dms" && !dms().some((dm) => dm.id === selected())) {
      const first = dms()[0];
      if (first) select(first.id);
    }
    try {
      localStorage.setItem(viewKey, next);
    } catch {
      /* Optional preference. */
    }
  };
  const [browsing, setBrowsing] = createSignal(false);
  const [creatingChannel, setCreatingChannel] = createSignal(false);
  const [channelsMenu, setChannelsMenu] = createSignal<{ x: number; y: number } | null>(null);
  const [preview, setPreview] = createSignal<Conversation | null>(null);
  let openingChannel = 0;
  const [loaded, setLoaded] = createSignal(false);
  const [selected, setSelected] = createSignal<string | null>(readLast());
  const [progress, setProgress] = createSignal<Progress | null>(null);
  const [connection, setConnection] = createSignal<ConnectionState | null>(null);
  // Changes for the open conversation, handed to the timeline.
  const [change, setChange] = createSignal<Change | null>(null, {
    equals: false,
  });
  // The query whose results fill the main pane, and the message to reveal
  // after opening a result (a fresh object per click, so it re-triggers).
  const [searchMaterials, setSearchMaterials] = createSignal(false);
  const [searching, setSearching] = createSignal<string | null>(null);
  const [jump, setJump] = createSignal<Jump | null>(null);
  const [searchRequest, setSearchRequest] = createSignal<SearchRequest | null>(null);
  // ⌘[ / ⌘] walk through conversations opened before, like Slack's history arrows.
  const past: string[] = [];
  let future: string[] = [];

  // Counts move with every message; re-read the list at most every 500 ms.
  let refreshTimer: number | undefined;
  const refreshSoon = () => {
    if (refreshTimer !== undefined) return;
    refreshTimer = window.setTimeout(async () => {
      refreshTimer = undefined;
      await loadConversations();
      setRevision((n) => n + 1);
    }, 500);
  };

  // The Activity badge is the slowest start-up read (it ranks every mention,
  // thread and reaction), so the sidebar paints without waiting for it.
  let badgeRequest = 0;
  const loadActivityBadge = () => {
    const n = ++badgeRequest;
    api.activity("all", true, 1, 0).then(
      (badge) => n === badgeRequest && setActivityBadge(badge.unread_count),
      () => {},
    );
  };

  const loadConversations = async () => {
    let list: Conversation[];
    loadActivityBadge();
    try {
      const [convs, direct, image] = await Promise.all([
        api.conversations(),
        api.directMessages(),
        api.teamIcon(),
      ]);
      list = convs;
      setDms(direct);
      setIcon(image);
      setReadError("");
    } catch (e) {
      setReadError(String(e));
      return;
    }
    setConversations(reconcile(list, { key: "id" }));
    setLoaded(true);
    if (!selected() || (!list.some((c) => c.id === selected()) && preview()?.id !== selected())) {
      const first = list.find((c) => c.kind === "public_channel" && !c.is_archived) ?? list[0];
      if (first) select(first.id);
    }
    if (view() === "dms" && !dms().some((dm) => dm.id === selected()) && dms()[0]) {
      select(dms()[0].id);
    }
  };

  const select = (id: string, fromHistory = false) => {
    const before = selected();
    if (!fromHistory && before && before !== id) {
      past.push(before);
      if (past.length > 100) past.shift();
      future = [];
    }
    openingChannel++;
    setBrowsing(false);
    if (preview()?.id !== id) setPreview(null);
    setSearching(null);
    setJump(null);
    setSelected(id);
    try {
      localStorage.setItem(LAST_KEY, id);
    } catch {
      // Storage is a convenience only.
    }
  };

  onMount(async () => {
    const unlisten = onChange((c) => {
      switch (c.type) {
        case "progress":
          setProgress(c.data);
          if (c.data.stage === "idle" || c.data.stage === "conversations") refreshSoon();
          // File and public-image caches finish after history was announced.
          // Rehydrate the open view from SQLite once the pass is complete.
          if (c.data.stage === "idle" && selected()) {
            setChange({ type: "history", data: { conversation_id: selected()! } });
          }
          break;
        case "connection":
          setConnection(c.data);
          break;
        case "presence":
          refreshPresence().catch(() => {});
          break;
        case "directory":
          refreshSoon();
          loadPeople();
          directoryChanged();
          refreshPresence().catch(() => {});
          break;
        case "read_marker":
          refreshSoon();
          break;
        case "history":
          refreshSoon();
          if (c.data.conversation_id === selected()) setChange(c);
          break;
        case "message":
        case "message_deleted":
        case "reactions":
          refreshSoon();
          if (c.data.conversation_id === selected()) setChange(c);
          break;
        case "typing":
          break;
      }
    });
    onCleanup(() => {
      unlisten.then((f) => f());
      window.clearTimeout(refreshTimer);
    });
    await unlisten;
    setProgress(await api.progress());
    await Promise.all([loadConversations(), loadPeople()]);
  });

  createEffect(() => {
    const ids = conversations
      .filter((c) => c.kind === "im" && !c.is_archived)
      .map((c) => c.dm_user_id)
      .filter((id): id is string => !!id);
    const profile = profileUser();
    if (profile) ids.unshift(profile);
    ids.unshift(props.status.user_id);
    watchPresence([...new Set(ids)].slice(0, 500)).catch(() => {});
  });
  onMount(() => {
    tickPresence();
    const timer = window.setInterval(tickPresence, 15_000);
    onCleanup(() => window.clearInterval(timer));
  });

  // Batched, so the timeline mounts (or switches) already knowing the target.
  const openHit = async (h: Hit) => {
    if (!conversations.some((c) => c.id === h.conversation_id)) {
      await openChannel(h.conversation_id, true);
    }
    if (view() === "files") chooseView("home");
    batch(() => {
      select(h.conversation_id);
      setJump(jumpOf(h));
    });
    // A reply: also open its thread (after the switch, which closes threads).
    if (h.thread_ts && h.thread_ts !== h.ts) setThread(h.thread_ts);
  };

  const openJump = (target: Jump) => {
    batch(() => {
      select(target.conversation_id);
      setJump(target);
    });
    if (target.thread_ts && target.thread_ts !== target.ts) setThread(target.thread_ts);
  };
  // Native focus is checked in Rust; the UI supplies only what is actually visible.
  createEffect(() => {
    const id = !browsing() && !searching() && !compose() && view() !== "files"
      ? current()?.id ?? null : null;
    api.notificationContext(id).catch(() => {});
  });
  onCleanup(() => { api.notificationContext(null).catch(() => {}); });
  onMount(() => {
    let disposed = false;
    let openingNotification = 0;
    const openNotification = async () => {
      try {
        const target = await api.notificationTarget();
        if (disposed || !target || target.team_id !== props.status.team_id) return;
        const request = ++openingNotification;
        await loadConversations();
        if (disposed || request !== openingNotification) return;
        setPreferencesOpen(false);
        setCompose(false);
        chooseView("home");
        closeProfile();
        openJump(target);
      } catch (error) { if (!disposed) setActionError(String(error)); }
    };
    const listener = onNotificationOpen(() => { void openNotification(); });
    listener.then(() => { if (!disposed) void openNotification(); });
    onCleanup(() => { disposed = true; listener.then((off) => off()); });
  });
  const composeIn = (id: string) => {
    const finish = () => {
      chooseView("home");
      select(id);
      requestAnimationFrame(() => {
        document.querySelector<HTMLElement>('.main .composer [contenteditable="true"]')?.focus();
      });
    };
    if (conversations.some((c) => c.id === id)) finish();
    else void loadConversations().then(finish);
  };
  const openConversation = (id: string) => {
    if (conversations.some((c) => c.id === id)) select(id);
    else void loadConversations().then(() => select(id));
  };

  const openChannel = async (id: string, fresh: boolean) => {
    const generation = ++openingChannel;
    try {
      let row = await api.channelPreview(id);
      if (fresh) {
        try {
          await api.channelPreview(id, true);
          row = await api.channelPreview(id);
        } catch (e) {
          if (generation === openingChannel) setActionError(String(e));
        }
      }
      if (generation !== openingChannel) return;
      chooseView("home");
      setPreview(row);
      select(id);
    } catch (e) {
      if (generation === openingChannel) setActionError(String(e));
      throw e;
    }
  };
  const actionCompleted = async (result: ChannelAction) => {
    await loadConversations();
    await openChannel(result.id, false);
    if (result.warning === "purpose_failed") {
      setChannelNotice("purpose_failed");
    }
    if (result.warning === "catch_up_failed") {
      setChannelNotice("catch_up_failed");
    }
  };
  const joinChannel = async (id: string) => actionCompleted(await api.joinChannel(id));
  const browseChannels = () => {
    chooseView("home");
    setSearching(null);
    setThread(null);
    setChannelDetails(null);
    closeProfile();
    setBrowsing(true);
  };
  const current = () => conversations.find((c) => c.id === selected())
    ?? (preview()?.id === selected() ? preview() : null);

  // Root ts of the thread open in the side panel; closed when switching
  // conversations, or with Esc (unless the viewer is on top).
  const [thread, setThread] = createSignal<string | null>(null);
  createEffect(
    on(
      selected,
      () => {
        setThread(null);
        setChannelDetails(null);
      },
      { defer: true },
    ),
  );
  // The thread and profile panels share the right pane: opening one closes
  // the other.
  createEffect(on(thread, (t) => t && closeProfile(), { defer: true }));
  createEffect(on(profileUser, (u) => u && setThread(null), { defer: true }));
  createEffect(on(thread, (t) => t && setChannelDetails(null), { defer: true }));
  createEffect(on(profileUser, (u) => u && setChannelDetails(null), { defer: true }));
  // Closes the top panel; returns false when none was open.
  const closePanel = () => {
    if (channelDetails()) setChannelDetails(null);
    else if (profileUser()) closeProfile();
    else if (thread()) setThread(null);
    else return false;
    return true;
  };
  const go = (from: string[], to: string[]) => {
    let id = from.pop();
    while (id && !conversations.some((c) => c.id === id) && preview()?.id !== id) id = from.pop();
    const now = selected();
    if (!id) return;
    if (now) to.push(now);
    if (view() === "files") chooseView("home");
    select(id, true);
  };
  onMount(() => {
    // Esc closes the top panel; with none open it marks the conversation read, as in Slack.
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || isViewing() || closePanel() || e.defaultPrevented) return;
      const target = e.target instanceof Element ? e.target : null;
      if (target?.closest('input, textarea, select, [role="dialog"], [role="alertdialog"], [role="menu"]')) return;
      const c = current();
      if (!c?.latest_ts || !hasUnread(c) || browsing() || searching() !== null || view() === "files") return;
      api.markRead(c.id, c.latest_ts).catch((err) => setActionError(String(err)));
    };
    window.addEventListener("keydown", onKey);
    onCleanup(() => window.removeEventListener("keydown", onKey));
  });

  onMount(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.keyCode === 229 || isViewing() || switcher()) return;
      const target = e.target instanceof Element ? e.target : null;
      if (target?.closest('[role="dialog"], [role="alertdialog"], [role="menu"]')) return;
      const editing = !!target?.closest('input, textarea, select, [contenteditable]:not([contenteditable="false"])');
      const action = conversationShortcut(e, isMac(), editing);
      if (!action) return;
      e.preventDefault();
      if (action === "switcher") { e.stopPropagation(); setSwitcher(true); return; }
      const c = current();
      switch (action) {
        case "home": case "dms": case "activity": return chooseView(action);
        case "browse": return browseChannels();
        case "compose": return setCompose(true);
        case "close-panel": return void closePanel();
        case "back": return go(past, future);
        case "forward": return go(future, past);
        case "search": return setSearchRequest({ prefill: "" });
        case "search-here": return setSearchRequest({ prefill: c ? scopeFilter(c) : "" });
        case "details":
          if (!c) return;
          if (channelDetails() === c.id) return setChannelDetails(null);
          return details(c);
      }
      const rows = sidebarOrder(conversations, settings().dm_sort, locale(), settings().show_muted, selected());
      const next = adjacentConversation(rows, selected(), action.startsWith("previous") ? -1 : 1, action.endsWith("unread"));
      if (next) {
        chooseView("home");
        select(next.id);
        requestAnimationFrame(() => {
          document.querySelector<HTMLElement>(`[data-conversation-id="${CSS.escape(next.id)}"]`)?.focus();
        });
      }
    };
    window.addEventListener("keydown", onKey, true);
    onCleanup(() => window.removeEventListener("keydown", onKey, true));
  });

  const SIDEBAR_KEY = "flek.sidebarWidth";
  const DETAIL_KEY = "flek.detailWidth";
  // Widths are kept as fractions of the frame; old pixel values are converted once.
  const startWidth = window.innerWidth - 78;
  const initialSize = (key: string, fallback: number) => {
    const value = readPanelSize(key, fallback, startWidth);
    if (value !== fallback) savePanelSize(key, value);
    return value;
  };
  const [sidebarWidth, setSidebarWidth] = createSignal(initialSize(SIDEBAR_KEY, DEFAULT_SIDEBAR));
  const [detailWidth, setDetailWidth] = createSignal(initialSize(DETAIL_KEY, DEFAULT_DETAIL));
  const [frameWidth, setFrameWidth] = createSignal(startWidth);
  const detailOpen = () =>
    !browsing() && view() !== "files" && !!(channelDetails() || profileUser() || (current() && thread()));
  const sizes = createMemo(() =>
    panelSizes(frameWidth(), sidebarWidth(), detailWidth(), detailOpen()),
  );
  let frame!: HTMLDivElement;
  onMount(() => {
    const observer = new ResizeObserver(() => setFrameWidth(frame.clientWidth));
    observer.observe(frame);
    setFrameWidth(frame.clientWidth);
    onCleanup(() => observer.disconnect());
  });

  return {
    conversations, view, icon, dms, activityBadge, revision, fileCategory, setFileCategory,
    switcher, setSwitcher, compose, setCompose, readError, actionError, setActionError, channelNotice,
    setChannelNotice, leaving, setLeaving, menu, setMenu, channelDetails, setChannelDetails,
    menuConversation, details, chooseView, browsing, setBrowsing, creatingChannel,
    setCreatingChannel, channelsMenu, setChannelsMenu, loaded, selected, progress, connection,
    change, searching, setSearching, searchMaterials, setSearchMaterials, searchRequest, setSearchRequest, jump, select, openHit, openJump, composeIn, openConversation, openChannel,
    actionCompleted, joinChannel, browseChannels, current, thread, setThread, sidebarWidth,
    setSidebarWidth, detailWidth, setDetailWidth, frameWidth, sizes, detailOpen, SIDEBAR_KEY,
    DETAIL_KEY, setFrame: (el: HTMLDivElement) => { frame = el; },
  };
}

function readLast(): string | null {
  try {
    return localStorage.getItem(LAST_KEY);
  } catch {
    return null;
  }
}
