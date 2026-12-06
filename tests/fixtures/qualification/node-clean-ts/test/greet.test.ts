import test from "node:test";
import assert from "node:assert";
import { hello } from "../src/greet.ts";

test("hello", () => {
  assert.strictEqual(hello("monde"), "bonjour monde");
});
