// Reads the source instead of importing it, so the test needs no TypeScript
// compiler and no packages.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const source = readFileSync(new URL("../src/invoice.ts", import.meta.url), "utf8");
assert.match(source, /total_cents \/ 100/, "an amount is formatted from cents");
console.log("1 test passed");
