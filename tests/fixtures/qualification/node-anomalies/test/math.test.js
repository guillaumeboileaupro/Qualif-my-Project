"use strict";
const test = require("node:test");
const assert = require("node:assert");
const { add, isEven } = require("../src/math.js");

test("add", () => assert.strictEqual(add(2, 3), 5));
test("isEven", () => assert.ok(isEven(4)));
