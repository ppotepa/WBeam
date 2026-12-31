import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import test from "node:test";
import { loadModule } from "./load-module.mjs";

const { en } = await loadModule("../src/i18n/en.ts");
const { pl } = await loadModule("../src/i18n/pl.ts");
const { saidInPolish } = await loadModule("../src/i18n/said.ts");
const { say, setLanguage, systemLanguage, t } = await loadModule("../src/i18n/index.ts");

const forms = (entry) => typeof entry === "string" ? [entry] : Object.values(entry);
const placeholders = (text) => [...new Set(text.match(/\{\w+\}/g))].sort().join();

test("both languages have the same texts with the same placeholders", () => {
  assert.deepEqual(Object.keys(pl).sort(), Object.keys(en).sort());
  for (const [key, english] of Object.entries(en)) {
    assert.equal(typeof pl[key], typeof english, key);
    const wanted = placeholders(forms(english).join(" "));
    for (const text of [...forms(english), ...forms(pl[key])]) {
      assert.ok(text.trim(), key);
      assert.equal(placeholders(text), wanted, `${key}: ${text}`);
    }
    if (typeof english !== "string") assert.deepEqual(Object.keys(pl[key]).sort(), ["few", "many", "one", "other"], key);
  }
});

test("Polish counts devices correctly", () => {
  setLanguage("pl");
  const devices = (count) => t("app.extendAll", { count });
  assert.match(devices(1), /1 urządzenie naraz/);
  for (const count of [2, 4, 22]) assert.match(devices(count), /urządzenia naraz/, String(count));
  for (const count of [5, 12, 25]) assert.match(devices(count), /urządzeń naraz/, String(count));
  setLanguage("en");
  assert.equal(devices(2), "Extend to 2 devices at once");
});

test("sentences of the service are shown in Polish", () => {
  const error = "stopped: There is no screen DP-2. Choose one that GNOME's settings show.";
  assert.equal(say(error), error);
  setLanguage("pl");
  assert.equal(say(error), "stopped: Nie ma ekranu DP-2. Wybierz taki, który widać w ustawieniach GNOME.");
  assert.equal(say("something new"), "something new");
  setLanguage("en");

  // The left side has to stay what the Rust sources say.
  const crates = new URL("../../../../host/rust/crates/", import.meta.url);
  const sources = readdirSync(crates, { recursive: true })
    .filter((name) => name.endsWith(".rs"))
    .map((name) => readFileSync(new URL(name.replaceAll("\\", "/"), crates), "utf8"))
    .join("\n")
    // A long sentence goes on in the next line there.
    .replace(/\\\r?\n\s*/g, "")
    .replace(/(?:\{\w*\}x)?\{\w*\}/g, "{}");
  for (const [english, polish] of saidInPolish) {
    assert.ok(sources.includes(`"${english}"`), english);
    assert.equal(polish.split("{}").length, english.split("{}").length, english);
  }
});

test("the system's language is used when nothing is chosen", () => {
  assert.equal(systemLanguage("pl-PL"), "pl");
  assert.equal(systemLanguage("de-DE"), "en");
  assert.equal(systemLanguage(""), "en");
});

test("codes from the program are said in the chosen language, other texts stay", () => {
  setLanguage("pl");
  assert.equal(say("@bad-code"), pl["native.bad-code"]);
  assert.match(say("@install-failed|Failure [X]"), /Failure \[X\]$/);
  assert.equal(say("adb: device offline"), "adb: device offline");
  assert.equal(say("@nothing-like-this"), "@nothing-like-this");
  setLanguage("en");
});

test("every code of the Rust side has a text", () => {
  const dir = new URL("../src-tauri/src/", import.meta.url);
  const codes = readdirSync(dir).flatMap((file) =>
    [...readFileSync(new URL(file, dir), "utf8").matchAll(/"@([a-z-]+)[|"]/g)].map((match) => match[1]));
  assert.ok(codes.length > 20, `${codes.length} codes`);
  assert.deepEqual(codes.filter((code) => !(`native.${code}` in en)), []);
});
