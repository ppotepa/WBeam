import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const app = readFileSync(new URL("../src/App.tsx", import.meta.url), "utf8");
const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
const config = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"));
const dialog = readFileSync(new URL("../src/components/AccessibleDialog.tsx", import.meta.url), "utf8");

test("Tauri window permits small screen layouts", () => {
  assert.ok(config.app.windows[0].minHeight <= 500);
  assert.ok(config.app.windows[0].minWidth <= 360);
  assert.match(css, /max-height: calc\(100dvh - 2rem\)/);
});

test("all dialogs use modal focus/escape management", () => {
  for (const name of ["OptionsDialog", "SettingsDialog", "WirelessDialog"]) {
    const source = read(`../src/components/${name}.tsx`);
    assert.match(source, /<AccessibleDialog\b/, name);
    assert.doesNotMatch(source, /<dialog\b/, name);
    assert.match(app, new RegExp(`<${name}\\b`));
  }
  assert.doesNotMatch(app, /<dialog\b/);
  assert.match(dialog, /dialog\.showModal\(\)/);
  assert.match(dialog, /dialog\.addEventListener\("cancel", onCancel\)/);
  assert.match(dialog, /previousFocus\?\.focus\(\)/);
  // Settings focuses its body; the first button there stops the service.
  const settings = read("../src/components/SettingsDialog.tsx");
  assert.match(settings, /<div class="dialog-body" tabindex="-1" data-initial-focus>/);
  assert.doesNotMatch(settings, /<h2[^>]*data-initial-focus/);
  assert.match(css, /\.dialog-body:focus, \.dialog-body:focus-visible \{ outline: none; \}/);
});

test("a long dialog shows that it scrolls and keeps its buttons in view", () => {
  assert.match(css, /::-webkit-scrollbar-thumb \{/);
  assert.match(css, /\.dialog-body \{[^}]*overflow-y: auto/);
  for (const name of ["OptionsDialog", "SettingsDialog", "WirelessDialog"]) {
    const source = read(`../src/components/${name}.tsx`);
    const [, afterBody] = source.split(/^ {8}<div class="dialog-body"[^\n]*>$/m);
    // The body ends before the buttons; a notice may sit between, outside the scroll.
    assert.match(afterBody, /^ {8}<\/div>\r?\n(?: {8}<Show .*\r?\n)? {8}<div class="dialog-actions">$/m, name);
  }
});

test("keyboard focus is visible and animation can be reduced", () => {
  assert.match(css, /:focus-visible/);
  assert.match(css, /prefers-reduced-motion/);
  // Several cards can be on screen, so each start button names its device.
  const card = read("../src/components/DeviceCard.tsx");
  assert.match(card, /aria-label=\{t\("card\.extendTo", \{ name: props\.device\.model \}\)\}/);
  assert.match(card, /aria-label=\{t\("card\.mirrorOn", \{ name: props\.device\.model \}\)\}/);
});

test("only the state title announces itself, not the figures that change every second", () => {
  const card = read("../src/components/DeviceCard.tsx");
  assert.match(card, /<strong role="status">\{props\.view\.title\}<\/strong>/);
  // The other one is what arrived of the files; a running transfer changes often and says nothing.
  assert.equal((card.match(/role="status"/g) || []).length, 2);
  assert.match(card, /<p class="notice ok" role="status">\{t\("files\.arrived"/);
});

test("the wireless Connect button sits outside the body and submits its form", () => {
  const wireless = read("../src/components/WirelessDialog.tsx");
  assert.match(wireless, /<form id="wireless-connect" onSubmit=\{connect\}>/);
  assert.match(wireless, /<button\s+class="btn primary" type="submit" form="wireless-connect"/);
});


test("a failed or incomplete step of the Wi-Fi window is read with its fields", () => {
  const wireless = read("../src/components/WirelessDialog.tsx");
  for (const step of ["pair", "connect"]) {
    assert.match(wireless, new RegExp(`id="${step}-error" role="alert"`));
    assert.match(wireless, new RegExp(`id="${step}-missing"`));
  }
  // Both pairing fields, the address to connect to, and both buttons.
  assert.equal(wireless.match(/aria-describedby=\{described\("pair"/g).length, 3);
  assert.equal(wireless.match(/aria-describedby=\{described\("connect"/g).length, 2);
});

test("the Wi-Fi window shows what it found first and keeps typing an address behind one closed step", () => {
  const wireless = read("../src/components/WirelessDialog.tsx");
  const order = ['t("wifi.found")', 't("wifi.qrButton")', 't("wifi.remembered")', '<Disclosure class="by-hand"', "<form onSubmit={pair}>", '<form id="wireless-connect"', "</Disclosure>"]
    .map((part) => wireless.indexOf(part));
  assert.ok(order.every((at, i) => at > (order[i - 1] ?? -1)), order.join(" "));
  assert.match(wireless, /<Disclosure class="by-hand" open=\{byHand\(\)\}/);
  // "Enter code" on a found device opens that step with its address.
  assert.match(wireless, /setByHand\(true\);\s*setPairAddress\(target\);\s*codeInput\.focus\(\);/);
});
