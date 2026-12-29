import { fileURLToPath } from "node:url";
import { build } from "esbuild";

// Bundle a source module with everything it imports, so tests run the real
// code (including Solid's client build) instead of matching its text.
export async function loadModule(relativePath) {
  const { outputFiles } = await build({
    entryPoints: [fileURLToPath(new URL(relativePath, import.meta.url))],
    bundle: true, write: false, format: "esm", target: "es2022",
    conditions: ["browser"], logLevel: "silent",
  });
  return import(`data:text/javascript;base64,${Buffer.from(outputFiles[0].text).toString("base64")}`);
}
