import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";

// The background script is a classic script over a global shim, so it is run in a context of
// its own with a shim that records what it is told.
function load() {
  const listeners = {};
  const on = (name) => ({ addListener: (f) => { listeners[name] = f; } });
  const shim = {
    answer: undefined,
    sent: [],
    action: { onClicked: on("action") },
    contextMenus: { create() {}, onClicked: on("menu") },
    omnibox: { onInputEntered: on("omnibox") },
    tabs: { query: async () => [] },
    runtime: {
      onInstalled: on("installed"),
      onMessage: on("message"),
      sendMessage: async (m) => { shim.sent.push(m); return shim.answer; },
    },
    openPanel: async () => {},
  };
  const source = fs.readFileSync(new URL("../shared/background.js", import.meta.url), "utf8");
  vm.runInContext(source, vm.createContext({ engramShim: shim, Date }));
  const pending = (windowId) => {
    let got;
    listeners.message({ type: "pending", windowId }, null, (r) => { got = r; });
    return got;
  };
  return { shim, listeners, pending };
}

test("work no panel answered waits for the panel of its own window", async () => {
  const { shim, listeners, pending } = load();
  // Another window's panel is open and, rightly, says nothing.
  shim.answer = undefined;
  await listeners.menu({ menuItemId: "engram-capture-page" }, { id: 7, windowId: 2 });
  assert.equal(shim.sent.length, 1);
  assert.equal(shim.sent[0].windowId, 2, "the work names the window it was asked in");
  assert.equal(pending(1), null, "another window's panel does not take it");
  const got = pending(2);
  assert.equal(got && got.type, "capture");
  assert.equal(got.scope, "page");
  assert.equal(pending(2), null, "and it is handed over once");
});

test("work its panel answered is not parked", async () => {
  const { shim, listeners, pending } = load();
  shim.answer = true;
  await listeners.menu({ menuItemId: "engram-search-selection", selectionText: "bravo" }, { id: 7, windowId: 2 });
  assert.equal(pending(2), null);
});

test("a panel that cannot say where it is still takes parked work", async () => {
  const { shim, listeners, pending } = load();
  shim.answer = undefined;
  await listeners.menu({ menuItemId: "engram-capture-selection" }, { id: 7, windowId: 2 });
  assert.equal(pending(undefined).scope, "selection");
});
