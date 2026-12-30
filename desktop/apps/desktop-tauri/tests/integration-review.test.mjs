import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

function read(path) {
  return readFileSync(new URL(path, import.meta.url), "utf8");
}

const hostProbe = read("../../../../host/rust/crates/wbeamd-core/src/infra/host_probe.rs");

test("EVDI capability checks real DRM cardN nodes and not nonexistent evdiN", () => {
  assert.match(hostProbe, /evdi_card_exists\(Path::new\("\/sys\/bus\/platform\/devices"\)/);
  assert.match(hostProbe, /dev_dri\.join\(name\.as_ref\(\)\)\.exists\(\)/);
  assert.match(hostProbe, /name\.len\(\) > 4/);
  assert.doesNotMatch(hostProbe, /starts_with\("evdi"\).*return true;/);
  assert.doesNotMatch(hostProbe, /\|\| Path::new\("\/sys\/devices\/evdi\/add"\)\.exists\(\)/);
});
