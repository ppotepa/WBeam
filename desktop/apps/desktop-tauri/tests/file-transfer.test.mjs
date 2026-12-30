import assert from "node:assert/strict";
import test from "node:test";
import { loadModule } from "./load-module.mjs";

const { createFileTransfers } = await loadModule("../src/managers/fileTransfer.ts");

const state = (over = {}) => ({ running: false, name: "", percent: null, done: 0, total: 0, arrived: [], error: "", ...over });

function fake(answers = [state()]) {
  const calls = [];
  const api = {
    sendFiles: async (serial, paths) => { calls.push(["send", serial, paths]); },
    filesStatus: async () => (answers.length > 1 ? answers.shift() : answers[0]),
    cancelFiles: async (serial) => { calls.push(["cancel", serial]); },
    pickFiles: async () => ["/home/u/a.txt"],
  };
  return { calls, files: createFileTransfers(api, 1) };
}

const at = { x: 1, y: 1 };
const drop = { type: "drop", paths: ["/home/u/a.txt"], position: at };

test("files dropped on a card go to that device and are followed until they are there", async () => {
  const { calls, files } = fake([
    state({ running: true, name: "a.txt", percent: 40, total: 1 }),
    state({ done: 1, total: 1, arrived: ["a (2).txt"] }),
  ]);
  await files.drag({ type: "over", position: at }, () => "TESTPAD2", ["TESTPAD1", "TESTPAD2"]);
  assert.equal(files.dropOn(), "TESTPAD2");
  await files.drag(drop, () => "TESTPAD2", ["TESTPAD1", "TESTPAD2"]);
  assert.deepEqual(calls, [["send", "TESTPAD2", ["/home/u/a.txt"]]]);
  assert.equal(files.dropOn(), "");
  assert.deepEqual(files.transfers().TESTPAD2.arrived, ["a (2).txt"]);
});

test("beside the cards a drop goes to the only device, never to one of several", async () => {
  const one = fake();
  await one.files.drag(drop, () => undefined, ["TESTPAD1"]);
  assert.equal(one.calls[0][1], "TESTPAD1");
  const two = fake();
  await two.files.drag(drop, () => undefined, ["TESTPAD1", "TESTPAD2"]);
  // An open dialog gives no devices at all.
  await two.files.drag(drop, () => "TESTPAD1", []);
  assert.deepEqual(two.calls, []);
});

test("a drop on a card that takes no files goes nowhere", async () => {
  const { calls, files } = fake();
  // The cable without USB debugging has a card, but no way for files.
  await files.drag({ type: "over", position: at }, () => "usb:TESTPAD2", ["TESTPAD1"]);
  assert.equal(files.dropOn(), "");
  await files.drag(drop, () => "usb:TESTPAD2", ["TESTPAD1"]);
  assert.deepEqual(calls, []);
});

test("a chosen file can be cancelled, and a failure stays on the card until cleared", async () => {
  const { calls, files } = fake([state({ error: "The device is full." })]);
  await files.pick("TESTPAD1");
  assert.equal(files.transfers().TESTPAD1.error, "The device is full.");
  files.cancel("TESTPAD1");
  assert.deepEqual(calls.at(-1), ["cancel", "TESTPAD1"]);
  files.dismiss("TESTPAD1");
  assert.equal(files.transfers().TESTPAD1, undefined);
});
