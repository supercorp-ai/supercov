"use strict";
const nativeAssert = require("node:assert");
const { createNodeAssertAdapter, setStrictAssertAdapter } = require("./nodeAssertAdapter.cjs");
const adapter = createNodeAssertAdapter(nativeAssert, "node:assert");
const strictAdapter = createNodeAssertAdapter(nativeAssert.strict, "node:assert/strict");
setStrictAssertAdapter(adapter, strictAdapter);
setStrictAssertAdapter(strictAdapter, strictAdapter);

module.exports = adapter;
