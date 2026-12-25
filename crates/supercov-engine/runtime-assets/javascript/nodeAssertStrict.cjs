"use strict";
const nativeAssert = require("node:assert/strict");
const { createNodeAssertAdapter, setStrictAssertAdapter } = require("./nodeAssertAdapter.cjs");
const adapter = createNodeAssertAdapter(nativeAssert, "node:assert/strict");
setStrictAssertAdapter(adapter, adapter);

module.exports = adapter;
