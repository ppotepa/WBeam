import assert from "node:assert/strict";
import test from "node:test";
import { loadModule } from "./load-module.mjs";

const { createServiceUpkeep } = await loadModule("../src/managers/serviceUpkeep.ts");

function watch() {
  let restarts = 0;
  const upkeep = createServiceUpkeep(async () => { restarts += 1; });
  return { upkeep, restarts: () => restarts };
}

test("an older service is restarted once by itself, and asked about only if that did not help", async () => {
  const { upkeep, restarts } = watch();
  assert.equal(upkeep.asks("1|2", false), false);
  await upkeep.look("1|2", false, true);
  // The same versions at the next looks: no loop, now the button is there.
  await upkeep.look("1|2", false, true);
  await upkeep.look("1|2", false, true);
  assert.equal(restarts(), 1);
  assert.equal(upkeep.asks("1|2", false), true);
  assert.equal(upkeep.asks("", false), false);
});

test("a running picture is never cut off; the message with the button stays instead", async () => {
  const { upkeep, restarts } = watch();
  await upkeep.look("1|2", true, true);
  await upkeep.look("1|2", false, false);
  assert.equal(restarts(), 0);
  assert.equal(upkeep.asks("1|2", true), true);
  await upkeep.look("1|2", false, true);
  assert.equal(restarts(), 1);
});
