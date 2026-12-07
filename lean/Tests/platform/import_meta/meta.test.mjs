import { test } from 'node:test'
import assert from 'node:assert/strict'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { where } from './sub/where.mjs'

test("a module's import.meta names its file and directory", () => {
  const [file, dir, url] = where()
  assert.equal(dir, resolve(import.meta.dirname, 'sub'))
  assert.equal(file, resolve(dir, 'where.mjs'))
  assert.equal(url, pathToFileURL(file).href)
  assert.equal(import.meta.filename, resolve(import.meta.dirname, 'meta.test.mjs'))
})
