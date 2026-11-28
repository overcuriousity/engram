// Chrome's MV3 service worker needs `importScripts`; Firefox's event page has loaded the scripts already.
if (!globalThis.engramShim && typeof importScripts === 'function') {
  importScripts('shim.js');
}

const shim = globalThis.engramShim;

// Firefox cannot open the panel without a listener.
shim.action.onClicked.addListener((tab) => {
  shim.openPanel(tab.id);
});

const MENU = {
  search: 'engram-search-selection',
  capture: 'engram-capture-selection',
  page: 'engram-capture-page',
};

shim.runtime.onInstalled.addListener(() => {
  shim.contextMenus.create({
    id: MENU.search,
    title: 'Search engram for this',
    contexts: ['selection'],
  });
  shim.contextMenus.create({
    id: MENU.capture,
    title: 'Capture selection',
    contexts: ['selection'],
  });
  // `activeTab` covers a context-menu click, so this path needs no host permission.
  shim.contextMenus.create({
    id: MENU.page,
    title: 'Capture this page',
    contexts: ['page'],
  });
});

// Work parked for a panel that has not registered its listener yet. It expires: a stale spot would run
// an old capture on whatever tab opens the panel next.
let pendingWork = null;
const PENDING_TTL_MS = 15000;

// Work names the window it was asked in, and only that window's panel takes it. Unaddressed work,
// or a panel that cannot say where it is, is handed over as before.
function forWindow(work, windowId) {
  return work.windowId == null || windowId == null || work.windowId === windowId;
}

function collect(windowId) {
  const parked = pendingWork;
  if (!parked) return null;
  if (Date.now() - parked.at > PENDING_TTL_MS) {
    pendingWork = null;
    return null;
  }
  // Another window's panel asking leaves it parked for the one it is for.
  if (!forWindow(parked.work, windowId)) return null;
  pendingWork = null;
  return parked.work;
}

async function handOver(work, tab) {
  const tabId = tab && tab.id;
  if (tab && tab.windowId != null) work.windowId = tab.windowId;
  pendingWork = { work, at: Date.now() };
  try {
    await shim.openPanel(tabId);
  } catch (e) {
    // Chrome may refuse outside a user gesture; the panel may be open already, so the send decides.
  }

  // Claimed before the `await`: whoever empties the spot owns delivery, so work never runs twice.
  if (!pendingWork || pendingWork.work !== work) return;
  pendingWork = null;

  // Only the panel the work is for answers. No answer, or no panel at all, parks it again.
  let taken = false;
  try {
    taken = Boolean(await shim.runtime.sendMessage(work));
  } catch (e) {
    // Nobody is listening yet.
  }
  // Re-parked only if nothing newer took the spot; the fresh timestamp is deliberate.
  if (!taken && !pendingWork) pendingWork = { work, at: Date.now() };
}

shim.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg && msg.type === 'pending') {
    sendResponse(collect(msg.windowId));
  }
  return false;
});

shim.contextMenus.onClicked.addListener(async (info, tab) => {
  // The panel is where results and errors are reported.
  if (info.menuItemId === MENU.search) {
    await handOver({ type: 'search', q: info.selectionText }, tab);
  } else if (info.menuItemId === MENU.capture) {
    await handOver({ type: 'capture', scope: 'selection' }, tab);
  } else if (info.menuItemId === MENU.page) {
    await handOver({ type: 'capture', scope: 'page' }, tab);
  }
});

shim.omnibox.onInputEntered.addListener(async (text) => {
  const [tab] = await shim.tabs.query({ active: true, currentWindow: true });
  await handOver({ type: 'search', q: text }, tab);
});
