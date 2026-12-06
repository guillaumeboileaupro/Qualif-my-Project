"use strict";
const test = require("node:test");
const assert = require("node:assert");

test("la sortie de build est disponible", () => {
  assert.strictEqual(require("../dist/value.js"), 42);
});
