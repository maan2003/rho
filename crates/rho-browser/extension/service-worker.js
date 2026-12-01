const HOST = "dev.rho.browser";
const pageTabs = new Map();
const tabPages = new Map();
// Page id -> the page id of the tab it was opened from. A ctrl-click and
// a link that targets a new tab both come through as an opener, which is
// the only moment the relation exists: Chrome forgets it, and the tab
// itself carries nothing that says where the reader came from.
const pageOrigins = new Map();
// Page id -> the id of the Rho bookmark that opened it, which opening that
// bookmark again brings back wherever the reader went in the tab since.
// Only `create` says it, so it is stored with the page like its origin.
const pageBookmarks = new Map();
let port;
let reconnectTimer;
let operations = Promise.resolve();
let canonicalWindowId;
const parkingTabs = new Set();

function enqueue(operation) {
  const result = operations.then(operation, operation);
  operations = result.catch(() => {});
  return result;
}

function pageKey(id) {
  return `page:${id}`;
}

async function getPageId(tabId) {
  return chrome.rhoPrivate.tabs.getId(tabId);
}

async function setPageId(tabId, id) {
  await chrome.rhoPrivate.tabs.setId(tabId, id);
}

async function removePageId(tabId) {
  await chrome.rhoPrivate.tabs.removeId(tabId);
}

function removePageMetadata(pageId) {
  if (!port || !pageId) return;
  try { port.postMessage({ event: "page-metadata-removed", page_id: pageId }); } catch (_) {}
}

function reportPageMetadata(tab, pageId = tabPages.get(tab?.id)) {
  if (!port || !pageId) return;
  try {
    port.postMessage({
      event: "page-metadata",
      page_id: pageId,
      title: tab?.title || "",
      url: tab?.url || "",
      // Where the reader was when they opened this tab. Reported every
      // time, because the metadata event replaces what Rho holds for the
      // page and dropping the field would drop the origin with it.
      opened_from: pageOrigins.get(pageId) || "",
      bookmark: pageBookmarks.get(pageId) || "",
      // When the reader was last on it, for listing pages most recent
      // first.
      last_accessed_ms: Math.floor(tab?.lastAccessed || 0),
    });
  } catch (_) {}
}

function reportTabState(state, tab, pageId = tabPages.get(tab?.id), reason = "") {
  if (!port || !pageId) return;
  try {
    port.postMessage({
      event: "tab-state",
      state,
      reason,
      page_id: pageId,
      tab_id: tab?.id,
      active: tab?.active,
      audible: tab?.audible,
      auto_discardable: tab?.autoDiscardable,
      discarded: tab?.discarded,
      frozen: tab?.frozen,
      status: tab?.status,
    });
  } catch (_) {}
}

async function rememberPage(id, tab, createdAt = Date.now(), launchUrl = tab.url || "", openedFrom = "") {
  // Re-emit the session command after restore so the browser-owned UUID is
  // part of both the restored tab and the newly recording session.
  await setPageId(tab.id, id);
  // Rho used to opt managed pages out of Brave's Memory Saver. Restore the
  // browser default for existing profiles and let Brave apply its native
  // eligibility checks before discarding a page.
  if (!tab.autoDiscardable) {
    tab = await chrome.tabs.update(tab.id, { autoDiscardable: true });
  }
  pageTabs.set(id, tab.id);
  tabPages.set(tab.id, id);
  const key = pageKey(id);
  const old = (await chrome.storage.local.get(key))[key];
  // The origin is stored with the page, because the service worker is
  // restarted at Chrome's convenience and Chrome cannot be asked again
  // where a tab came from.
  const origin = openedFrom || old?.opened_from || "";
  if (origin) pageOrigins.set(id, origin);
  const bookmark = pageBookmarks.get(id) || old?.bookmark || "";
  if (bookmark) pageBookmarks.set(id, bookmark);
  reportTabState("registered", tab, id);
  // Read again: a page that loaded while it was being registered had its
  // title and address changes dropped, as `tabPages` did not know it yet.
  reportPageMetadata(await chrome.tabs.get(tab.id).catch(() => tab), id);
  await chrome.storage.local.set({
    [key]: {
      id,
      launch_url: old?.launch_url || launchUrl,
      created_at_ms: old?.created_at_ms || createdAt,
      closing: old?.closing || false,
      opened_from: origin,
      bookmark,
    },
  });
}

async function makePage(tab, id = crypto.randomUUID(), openedFrom = "") {
  const current = await chrome.tabs.get(tab.id);
  await rememberPage(id, current, Date.now(), current.url || "", openedFrom);
  return id;
}

async function reconcile() {
  pageTabs.clear();
  tabPages.clear();
  pageOrigins.clear();
  pageBookmarks.clear();
  let tabs = await chrome.tabs.query({ windowType: "normal" });
  const windows = await chrome.windows.getAll({ windowTypes: ["normal"] });
  if (!windows.some((window) => window.id === canonicalWindowId)) {
    canonicalWindowId = windows.find((window) => window.focused)?.id ?? windows[0]?.id;
  }
  if (canonicalWindowId !== undefined) {
    for (const tab of tabs) {
      if (tab.windowId !== canonicalWindowId) {
        await chrome.tabs.move(tab.id, { windowId: canonicalWindowId, index: -1 });
      }
    }
  }

  tabs = await chrome.tabs.query({ windowType: "normal" });
  for (const tab of tabs) {
    const id = await getPageId(tab.id);
    if (!id) continue;
    if (pageTabs.has(id)) {
      await makePage(tab);
    } else {
      await rememberPage(id, tab);
    }
  }

  // Extension storage is authoritative if Chrome could not restore a tab.
  const stored = await chrome.storage.local.get(null);
  for (const [key, record] of Object.entries(stored)) {
    if (!key.startsWith("page:")) continue;
    if (record.closing) {
      const tabId = pageTabs.get(record.id);
      if (tabId !== undefined) {
        const tab = await chrome.tabs.get(tabId).catch(() => undefined);
        if (tab) {
          await ensureParkingTab(tab);
          pageTabs.delete(record.id);
          tabPages.delete(tab.id);
          await chrome.tabs.remove(tab.id);
        }
      }
      await chrome.storage.local.remove(key);
      continue;
    }
    if (pageTabs.has(record.id)) continue;
    try {
      const parsed = new URL(record.launch_url);
      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") continue;
      let tab = tabs.find(
        (candidate) => !tabPages.has(candidate.id) && candidate.url === record.launch_url,
      );
      tab ??= await chrome.tabs.create({
          windowId: canonicalWindowId,
          url: record.launch_url,
          active: false,
        });
      await makePage(tab, record.id);
    } catch (_) {}
  }
  tabs = await chrome.tabs.query({ windowType: "normal" });
}

async function findPage(id) {
  let tabId = pageTabs.get(id);
  if (tabId !== undefined) {
    try {
      return await chrome.tabs.get(tabId);
    } catch (_) {
      pageTabs.delete(id);
      tabPages.delete(tabId);
    }
  }
  await reconcile();
  tabId = pageTabs.get(id);
  if (tabId === undefined) throw new Error(`browser page not found: web-${id}`);
  return chrome.tabs.get(tabId);
}

// `bookmark`, when a bookmark opens the page, is that bookmark's id.
async function createPage(url, bookmark = "") {
  const parsed = new URL(url);
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error("browser URL must use http or https");
  }
  const remember = (id) => {
    if (bookmark) pageBookmarks.set(id, bookmark);
    else pageBookmarks.delete(id);
    return { id, launch_url: url, created_at_ms: Date.now(), bookmark };
  };
  // Inside the embedded compositor no window may ever hold OS focus, and
  // lastFocusedWindow queries then reject with "No current window".
  let tab = (await chrome.tabs.query({ active: true, lastFocusedWindow: true }).catch(() => []))[0];
  if (tab && (tab.url === "chrome://newtab/" || tab.url === "about:blank")) {
    let id = tabPages.get(tab.id);
    if (!id) id = await makePage(tab);
    const record = remember(id);
    await chrome.storage.local.set({ [pageKey(id)]: record });
    tab = await chrome.tabs.update(tab.id, { url, active: true });
    reportPageMetadata(tab, id);
    return record;
  }
  if (canonicalWindowId === undefined) await reconcile();
  const windowId = canonicalWindowId;
  if (windowId === undefined) {
    // Still no normal window (fresh profile before session restore):
    // tabs.create would fall back to the nonexistent "current window".
    const created = await chrome.windows.create({ url, focused: true });
    canonicalWindowId = created.id;
    tab = created.tabs?.[0] ?? (await chrome.tabs.query({ windowId: created.id }))[0];
  } else {
    tab = await chrome.tabs.create({ windowId, url, active: true });
  }
  const id = crypto.randomUUID();
  const record = remember(id);
  await makePage(tab, id);
  await chrome.storage.local.set({ [pageKey(id)]: record });
  await activatePage(id);
  return record;
}

async function activatePage(id) {
  let tab = await findPage(id);
  if (canonicalWindowId === undefined || tab.windowId !== canonicalWindowId) {
    await reconcile();
    tab = await findPage(id);
  }
  reportTabState("focus-requested", tab, id);
  tab = await chrome.tabs.update(tab.id, { active: true });
  await chrome.windows.update(tab.windowId, { focused: true });
  // tabs.update can resolve without the activation taking effect; a
  // background renderer never draws, so the host would wait forever on the
  // handoff frame. Verify and retry, and fail loudly instead of wedging.
  for (let attempt = 0; !tab.active && attempt < 3; attempt++) {
    await new Promise((resolve) => setTimeout(resolve, 50));
    tab = await chrome.tabs.update(tab.id, { active: true });
  }
  tab = await chrome.tabs.get(tab.id);
  reportTabState("focus-completed", tab, id);
  if (!tab.active) throw new Error(`tab ${tab.id} did not become active`);
  return { id };
}

async function closePage(id) {
  const tab = await findPage(id);
  await ensureParkingTab(tab);
  const key = pageKey(id);
  const record = (await chrome.storage.local.get(key))[key];
  await chrome.storage.local.set({ [key]: { ...record, closing: true } });
  await removePageId(tab.id);
  removePageMetadata(id);
  pageTabs.delete(id);
  tabPages.delete(tab.id);
  pageBookmarks.delete(id);
  await chrome.tabs.remove(tab.id);
  await chrome.storage.local.remove(key);
  return { id };
}

async function ensureParkingTab(tab) {
  const windowTabs = await chrome.tabs.query({ windowId: tab.windowId });
  if (windowTabs.length !== 1) return;
  const parking = await chrome.tabs.create({
    windowId: tab.windowId,
    url: chrome.runtime.getURL("parking.html"),
    active: false,
  });
  parkingTabs.add(parking.id);
}

async function listPages(limit = 100) {
  await reconcile();
  const tabs = await chrome.tabs.query({ windowType: "normal" });
  const records = [];
  for (const tab of tabs) {
    const id = tabPages.get(tab.id);
    if (!id) continue;
    const stored = (await chrome.storage.local.get(pageKey(id)))[pageKey(id)];
    records.push({
      id,
      launch_url: stored?.launch_url || tab.url || "",
      created_at_ms: stored?.created_at_ms || 0,
      last_accessed_ms: tab.lastAccessed || 0,
    });
  }
  records.sort((a, b) => b.last_accessed_ms - a.last_accessed_ms);
  return records.slice(0, Math.max(0, Math.min(limit, 1000)));
}

async function dispatch(message) {
  switch (message.method) {
    case "create": return createPage(message.params.url, message.params.bookmark || "");
    case "focus": return activatePage(message.params.id);
    case "close": return closePage(message.params.id);
    case "list": return listPages(message.params?.limit);
    default: throw new Error(`unknown browser method: ${message.method}`);
  }
}

function connect() {
  clearTimeout(reconnectTimer);
  port = chrome.runtime.connectNative(HOST);
  port.onMessage.addListener((message) => {
    const received = performance.now();
    const handlerUs = () => Math.round((performance.now() - received) * 1000);
    enqueue(() => dispatch(message)).then(
      (result) => port?.postMessage({ id: message.id, ok: true, result, handler_us: handlerUs() }),
      (error) => port?.postMessage({ id: message.id, ok: false, error: String(error?.message || error), handler_us: handlerUs() }),
    );
  });
  port.onDisconnect.addListener(() => {
    port = undefined;
    reconnectTimer = setTimeout(connect, 1000);
  });
}

// A tab opened from a page Rho knows becomes a page itself, and remembers
// where it came from. Only tabs with an opener: a fresh tab the reader
// opened for its own sake belongs to nothing and stays out of the store.
chrome.tabs.onCreated.addListener((tab) => {
  const origin = tab.openerTabId !== undefined && tabPages.get(tab.openerTabId);
  if (!origin) return;
  enqueue(async () => {
    try {
      await makePage(await chrome.tabs.get(tab.id), crypto.randomUUID(), origin);
    } catch (_) {}
  });
});

chrome.tabs.onActivated.addListener(async ({ tabId }) => {
  const id = tabPages.get(tabId);
  if (!id) return;
  try {
    const tab = await chrome.tabs.get(tabId);
    reportTabState("activated", tab, id);
    reportPageMetadata(tab, id);
  } catch (_) {}
});

chrome.tabs.onRemoved.addListener((tabId, removeInfo) => {
  if (removeInfo.isWindowClosing || parkingTabs.delete(tabId)) return;
  const id = tabPages.get(tabId);
  if (!id) return;
  reportTabState("removed", { id: tabId }, id, "tab-removed");
  removePageMetadata(id);
  tabPages.delete(tabId);
  pageTabs.delete(id);
  pageOrigins.delete(id);
  pageBookmarks.delete(id);
  chrome.storage.local.remove(pageKey(id));
});

chrome.tabs.onReplaced.addListener((addedTabId, removedTabId) => {
  const id = tabPages.get(removedTabId);
  if (!id) return;
  tabPages.delete(removedTabId);
  tabPages.set(addedTabId, id);
  pageTabs.set(id, addedTabId);
  setPageId(addedTabId, id).catch(() => {});
  chrome.tabs.get(addedTabId).then(
    (tab) => reportTabState("replaced", tab, id, "tab-replaced"),
    () => {},
  );
});

chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  const id = tabPages.get(tabId);
  if (!id) return;
  if (Object.hasOwn(changeInfo, "title") || Object.hasOwn(changeInfo, "url")) {
    reportPageMetadata(tab, id);
  }
  const lifecycle = ["discarded", "frozen", "status"]
    .filter((field) => Object.hasOwn(changeInfo, field));
  if (lifecycle.length > 0) {
    reportTabState("updated", tab, id, lifecycle.join(","));
  }
});

chrome.runtime.onMessage.addListener((message, sender) => {
  if (sender.id !== chrome.runtime.id || !sender.tab) return;
  if (message?.type !== "rho-visibility") return;
  // Top-level page visibility as the renderer sees it: the direct signal for
  // "the tab never actually became visible" handoff stalls.
  if (sender.frameId !== undefined && sender.frameId !== 0) return;
  reportTabState(message.visible ? "page-visible" : "page-hidden", sender.tab);
});

chrome.runtime.onMessage.addListener((message, sender) => {
  if (
    sender.id !== chrome.runtime.id ||
    !sender.tab?.active ||
    (sender.documentLifecycle && sender.documentLifecycle !== "active") ||
    message?.type !== "rho-browser-command"
  ) return;
  switch (message.command) {
    // VIMFX PARITY TODO(rhoPrivate.vim): Chromium's extension API only moves
    // one history entry. Replace these with historyGo(tabId, signedCount) when
    // the Brave fork exposes its NavigationController through the fixed
    // component-extension API.
    // case "back": return chrome.rhoPrivate.vim.historyGo(
    //   sender.tab.id, -Math.max(1, message.count || 1));
    // case "forward": return chrome.rhoPrivate.vim.historyGo(
    //   sender.tab.id, Math.max(1, message.count || 1));
    case "back": return chrome.tabs.goBack(sender.tab.id);
    case "forward": return chrome.tabs.goForward(sender.tab.id);
    case "reload": return chrome.tabs.reload(sender.tab.id);
    case "reload-force": return chrome.tabs.reload(sender.tab.id, { bypassCache: true });
    case "reload-all": return Promise.all(
      [...tabPages.keys()].map((tabId) => chrome.tabs.reload(tabId).catch(() => {})),
    );
    case "reload-all-force": return Promise.all(
      [...tabPages.keys()].map((tabId) => chrome.tabs.reload(
        tabId,
        { bypassCache: true },
      ).catch(() => {})),
    );
    case "stop-all": return Promise.all(
      [...tabPages.keys()].map((tabId) => chrome.tabs.sendMessage(
        tabId,
        { type: "rho-vim-stop" },
        { frameId: 0 },
      ).catch(() => {})),
    );
    default: return undefined;
  }
});

chrome.runtime.onMessage.addListener((message, sender) => {
  if (
    sender.id !== chrome.runtime.id ||
    message?.type !== "rho-frame-telemetry" ||
    !sender.tab
  ) return;
  const pageId = tabPages.get(sender.tab.id);
  if (!port || !pageId) return;
  try {
    port.postMessage({
      event: "frame-telemetry",
      page_id: pageId,
      tab_id: sender.tab.id,
      frames: message.frames | 0,
      window_ms: message.window_ms | 0,
      mean_interval_us: message.mean_interval_us | 0,
      p95_interval_us: message.p95_interval_us | 0,
      max_interval_us: message.max_interval_us | 0,
      long_frames: message.long_frames | 0,
    });
  } catch (_) {}
});

chrome.windows.onCreated.addListener(() => {
  enqueue(reconcile).catch(() => {});
});

enqueue(reconcile).catch(() => {});
connect();
