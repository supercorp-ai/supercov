import { test } from 'node:test'
import assert from 'node:assert/strict'

test('delete and Reflect.deleteProperty of non-enumerable properties', () => {
  const o = {}
  Object.defineProperty(o, 'hasColors', { value: () => true, configurable: true })
  Object.defineProperty(o, 'fixed', { value: 1 })
  assert.equal(Reflect.deleteProperty(o, 'hasColors'), true)
  assert.equal('hasColors' in o, false)
  assert.equal(Reflect.deleteProperty(o, 'fixed'), false)
  assert.equal(o.fixed, 1)
})

test('a class method is configurable, a class prototype and an array length are not', () => {
  class A {
    m() {
      return 1
    }
  }
  const a = new A()
  assert.equal(delete A.prototype.m, true)
  assert.equal(typeof a.m, 'undefined')
  assert.equal(Reflect.deleteProperty(A, 'prototype'), false)
  assert.throws(() => {
    delete [1, 2].length
  }, TypeError)
  assert.equal(Reflect.deleteProperty([1], 'length'), false)
  assert.throws(() => Reflect.deleteProperty(1, 'x'), TypeError)
})
