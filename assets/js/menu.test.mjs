import test from "node:test";
import assert from "node:assert/strict";
import { closeOthers, typeahead } from "./menu.js";

const opts = ["Default", "Compact", "Dark", "Light"];

test("type-ahead finds the next match after the current one and wraps", () => {
  assert.equal(typeahead(opts, "d", 0), 2);
  assert.equal(typeahead(opts, "d", 2), 0);
  assert.equal(typeahead(opts, "co", -1), 1);
  assert.equal(typeahead(opts, "x", 0), -1);
});

test("a click outside closes an open menu and leaves the one clicked in", () => {
  const menu = (inside, hidden) => {
    const list = { hidden };
    const button = { expanded: "true", setAttribute(_, v) { this.expanded = v; } };
    return {
      list,
      button,
      contains: () => inside,
      querySelector: (sel) => (sel === ".oc-menu" ? list : button),
    };
  };
  const [clickedIn, open, shut] = [menu(true, false), menu(false, false), menu(false, true)];
  closeOthers({}, [clickedIn, open, shut]);
  assert.equal(clickedIn.list.hidden, false);
  assert.equal(open.list.hidden, true);
  assert.equal(open.button.expanded, "false");
  assert.equal(shut.button.expanded, "true", "an already closed menu is left alone");
});
