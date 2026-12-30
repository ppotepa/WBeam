import assert from "node:assert/strict";
import test from "node:test";
import { loadModule } from "./load-module.mjs";

const { lookForRelease } = await loadModule("../src/managers/releaseNotice.ts");

test("an answer that comes after the notices were switched off is not shown", async () => {
  let wanted = true;
  let answer;
  const shown = [];
  const asked = lookForRelease(() => wanted, () => new Promise((resolve) => { answer = resolve; }), (found) => shown.push(found));
  wanted = false;
  answer({ version: "9.9.9" });
  await asked;
  assert.deepEqual(shown, []);
});
