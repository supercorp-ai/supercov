// zod (v4 classic and mini, and the v3 entry) for programs run in Lean: schemas that parse the way
// zod 4 does for the constructs the MCP SDK and its users build (objects, strings, numbers,
// literals, unions, records, arrays, optionals, defaults, preprocess, refine, transform). Each
// schema carries `_zod.def` in zod 4's shape (type, shape, innerType, values), which the SDK's
// zod-compat helpers read. Issue messages follow zod 4's wording; anything else is a model.

const NEVER = Object.freeze({ status: 'aborted' })

function received(x) {
  if (x === null) return 'null'
  if (Array.isArray(x)) return 'array'
  if (typeof x === 'number' && Number.isNaN(x)) return 'NaN'
  return typeof x
}

function plainObject(x) {
  return typeof x === 'object' && x !== null && !Array.isArray(x)
}

export class ZodError extends Error {
  constructor(issues) {
    super(JSON.stringify(issues, null, 2))
    this.name = 'ZodError'
    this.issues = issues
  }
}

// A parse context gathers issues; `run` returns the parsed value or NEVER.
class Ctx {
  constructor() {
    this.issues = []
  }
  issue(path, fields) {
    this.issues.push({ ...fields, path: path.slice() })
    return NEVER
  }
}

function typeIssue(ctx, path, expected, input) {
  return ctx.issue(path, {
    expected,
    code: 'invalid_type',
    message: `Invalid input: expected ${expected}, received ${received(input)}`,
  })
}

export class ZodType {
  constructor(def) {
    this._zod = { def }
    this.def = def
    this.description = undefined
  }
  _clone(extra) {
    const s = new this.constructor({ ...this._zod.def, ...extra })
    s.description = this.description
    return s
  }
  run(input, ctx, path) {
    return this._check(this._parse(input, ctx, path), ctx, path)
  }
  _check(value, ctx, path) {
    const checks = this._zod.def.checks
    if (value === NEVER || checks === undefined) return value
    for (const check of checks) {
      const message = check(value)
      if (message !== undefined) {
        if (typeof message === 'object') return ctx.issue(path, message)
        ctx.issue(path, { code: 'custom', message })
      }
    }
    return value
  }
  _addCheck(check) {
    const checks = this._zod.def.checks === undefined ? [] : this._zod.def.checks
    return this._clone({ checks: [...checks, check] })
  }
  safeParse(input) {
    return safeParse(this, input)
  }
  parse(input) {
    return parse(this, input)
  }
  async parseAsync(input) {
    return parse(this, input)
  }
  async safeParseAsync(input) {
    return safeParse(this, input)
  }
  optional() {
    return new ZodOptional({ type: 'optional', innerType: this })
  }
  nullable() {
    return new ZodNullable({ type: 'nullable', innerType: this })
  }
  nullish() {
    return this.nullable().optional()
  }
  default(value) {
    return new ZodDefault({ type: 'default', innerType: this, defaultValue: value })
  }
  catch(value) {
    return new ZodCatch({ type: 'catch', innerType: this, catchValue: value })
  }
  describe(description) {
    const s = this._clone({})
    s.description = description
    return s
  }
  meta(data) {
    return data !== undefined && typeof data.description === 'string' ? this.describe(data.description) : this
  }
  or(other) {
    return union([this, other])
  }
  and(other) {
    return intersection(this, other)
  }
  array() {
    return array(this)
  }
  refine(test, params) {
    const message = typeof params === 'string' ? params : params !== undefined && params.message !== undefined ? params.message : 'Invalid input'
    return this._addCheck((v) => (test(v) ? undefined : message))
  }
  superRefine(fn) {
    return new ZodPipe({ type: 'pipe', in: this, out: new ZodRefinement({ type: 'custom', fn }) })
  }
  transform(fn) {
    return new ZodPipe({ type: 'pipe', in: this, out: new ZodTransform({ type: 'transform', transform: fn }) })
  }
  pipe(out) {
    return new ZodPipe({ type: 'pipe', in: this, out })
  }
  isOptional() {
    return this.safeParse(undefined).success
  }
  isNullable() {
    return this.safeParse(null).success
  }
}

export class ZodString extends ZodType {
  _parse(input, ctx, path) {
    return typeof input === 'string' ? input : typeIssue(ctx, path, 'string', input)
  }
  min(n, message) {
    return this._addCheck((v) => (v.length >= n ? undefined : { origin: 'string', code: 'too_small', minimum: n, inclusive: true, message: message === undefined ? `Too small: expected string to have >=${n} characters` : message }))
  }
  max(n, message) {
    return this._addCheck((v) => (v.length <= n ? undefined : { origin: 'string', code: 'too_big', maximum: n, inclusive: true, message: message === undefined ? `Too big: expected string to have <=${n} characters` : message }))
  }
  length(n) {
    return this.min(n).max(n)
  }
  nonempty(message) {
    return this.min(1, message)
  }
  startsWith(prefix) {
    return this._addCheck((v) => (v.startsWith(prefix) ? undefined : { origin: 'string', code: 'invalid_format', format: 'starts_with', prefix, message: `Invalid string: must start with "${prefix}"` }))
  }
  endsWith(suffix) {
    return this._addCheck((v) => (v.endsWith(suffix) ? undefined : { origin: 'string', code: 'invalid_format', format: 'ends_with', suffix, message: `Invalid string: must end with "${suffix}"` }))
  }
  regex(re, message) {
    return this._addCheck((v) => (re.test(v) ? undefined : { origin: 'string', code: 'invalid_format', format: 'regex', message: message === undefined ? 'Invalid string: must match pattern' : message }))
  }
  url() {
    return this._addCheck((v) => (/^[a-zA-Z][a-zA-Z0-9+.-]*:[^\s]*$/.test(v) ? undefined : { code: 'invalid_format', format: 'url', message: 'Invalid URL' }))
  }
  email() {
    return this._addCheck((v) => (/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(v) ? undefined : { origin: 'string', code: 'invalid_format', format: 'email', message: 'Invalid email address' }))
  }
  uuid() {
    return this._addCheck((v) => (/^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/.test(v) ? undefined : { origin: 'string', code: 'invalid_format', format: 'uuid', message: 'Invalid UUID' }))
  }
  base64() {
    return this._addCheck((v) => (/^$|^(?:[0-9a-zA-Z+/]{4})*(?:(?:[0-9a-zA-Z+/]{2}==)|(?:[0-9a-zA-Z+/]{3}=))?$/.test(v) ? undefined : { code: 'invalid_format', format: 'base64', message: 'Invalid base64-encoded string' }))
  }
  datetime() {
    return this._addCheck((v) => (/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:?\d{2})$/.test(v) ? undefined : { origin: 'string', code: 'invalid_format', format: 'datetime', message: 'Invalid ISO datetime' }))
  }
  trim() {
    return this.transform((v) => v.trim())
  }
}

export class ZodNumber extends ZodType {
  _parse(input, ctx, path) {
    let x = input
    if (this._zod.def.coerce) x = Number(input)
    return typeof x === 'number' && !Number.isNaN(x) && x !== Infinity && x !== -Infinity ? x : typeIssue(ctx, path, 'number', x)
  }
  int() {
    return this._addCheck((v) => (Number.isInteger(v) ? undefined : { expected: 'int', format: 'safeint', code: 'invalid_type', message: 'Invalid input: expected int, received number' }))
  }
  min(n, message) {
    return this._addCheck((v) => (v >= n ? undefined : { origin: 'number', code: 'too_small', minimum: n, inclusive: true, message: message === undefined ? `Too small: expected number to be >=${n}` : message }))
  }
  max(n, message) {
    return this._addCheck((v) => (v <= n ? undefined : { origin: 'number', code: 'too_big', maximum: n, inclusive: true, message: message === undefined ? `Too big: expected number to be <=${n}` : message }))
  }
  gte(n, message) {
    return this.min(n, message)
  }
  lte(n, message) {
    return this.max(n, message)
  }
  positive() {
    return this._addCheck((v) => (v > 0 ? undefined : { origin: 'number', code: 'too_small', minimum: 0, inclusive: false, message: 'Too small: expected number to be >0' }))
  }
  nonnegative() {
    return this.min(0)
  }
  finite() {
    return this
  }
}

export class ZodBoolean extends ZodType {
  _parse(input, ctx, path) {
    return typeof input === 'boolean' ? input : typeIssue(ctx, path, 'boolean', input)
  }
}

export class ZodNull extends ZodType {
  _parse(input, ctx, path) {
    return input === null ? input : typeIssue(ctx, path, 'null', input)
  }
}

export class ZodUndefined extends ZodType {
  _parse(input, ctx, path) {
    return input === undefined ? input : typeIssue(ctx, path, 'undefined', input)
  }
}

export class ZodUnknown extends ZodType {
  _parse(input) {
    return input
  }
}

export class ZodAny extends ZodUnknown {}

export class ZodNever extends ZodType {
  _parse(input, ctx, path) {
    return typeIssue(ctx, path, 'never', input)
  }
}

export class ZodLiteral extends ZodType {
  _parse(input, ctx, path) {
    const values = this._zod.def.values
    if (values.includes(input)) return input
    return ctx.issue(path, {
      code: 'invalid_value',
      values,
      message: values.length === 1 ? `Invalid input: expected ${JSON.stringify(values[0])}` : `Invalid option: expected one of ${values.map((v) => JSON.stringify(v)).join('|')}`,
    })
  }
}

export class ZodEnum extends ZodType {
  constructor(def) {
    super(def)
    this.options = Object.values(def.entries)
    this.enum = def.entries
  }
  _parse(input, ctx, path) {
    if (this.options.includes(input)) return input
    return ctx.issue(path, {
      code: 'invalid_value',
      values: this.options,
      message: `Invalid option: expected one of ${this.options.map((v) => JSON.stringify(v)).join('|')}`,
    })
  }
}

export class ZodOptional extends ZodType {
  _parse(input, ctx, path) {
    return input === undefined ? undefined : this._zod.def.innerType.run(input, ctx, path)
  }
  unwrap() {
    return this._zod.def.innerType
  }
}

export class ZodNullable extends ZodType {
  _parse(input, ctx, path) {
    return input === null ? null : this._zod.def.innerType.run(input, ctx, path)
  }
  unwrap() {
    return this._zod.def.innerType
  }
}

export class ZodDefault extends ZodType {
  _parse(input, ctx, path) {
    const d = this._zod.def.defaultValue
    if (input === undefined) return typeof d === 'function' ? d() : d
    return this._zod.def.innerType.run(input, ctx, path)
  }
  removeDefault() {
    return this._zod.def.innerType
  }
  unwrap() {
    return this._zod.def.innerType
  }
}

export class ZodCatch extends ZodType {
  _parse(input, ctx, path) {
    const inner = new Ctx()
    const v = this._zod.def.innerType.run(input, inner, path)
    if (inner.issues.length === 0) return v
    const c = this._zod.def.catchValue
    return typeof c === 'function' ? c({ input, error: new ZodError(inner.issues) }) : c
  }
}

export class ZodArray extends ZodType {
  _parse(input, ctx, path) {
    if (!Array.isArray(input)) return typeIssue(ctx, path, 'array', input)
    const out = []
    for (let i = 0; i < input.length; i++) {
      path.push(i)
      out.push(this._zod.def.element.run(input[i], ctx, path))
      path.pop()
    }
    return out
  }
  min(n) {
    return this._addCheck((v) => (v.length >= n ? undefined : { origin: 'array', code: 'too_small', minimum: n, inclusive: true, message: `Too small: expected array to have >=${n} items` }))
  }
  max(n) {
    return this._addCheck((v) => (v.length <= n ? undefined : { origin: 'array', code: 'too_big', maximum: n, inclusive: true, message: `Too big: expected array to have <=${n} items` }))
  }
  nonempty() {
    return this.min(1)
  }
}

export class ZodObject extends ZodType {
  constructor(def) {
    super(def)
    this.shape = def.shape
  }
  _parse(input, ctx, path) {
    if (!plainObject(input)) return typeIssue(ctx, path, 'object', input)
    const { shape, catchall, unknownKeys } = this._zod.def
    const out = {}
    for (const key of Object.keys(shape)) {
      const has = Object.prototype.hasOwnProperty.call(input, key)
      path.push(key)
      const v = shape[key].run(input[key], ctx, path)
      path.pop()
      if (v !== undefined || has) out[key] = v
    }
    const extra = Object.keys(input).filter((k) => !Object.prototype.hasOwnProperty.call(shape, k))
    if (catchall !== undefined) {
      for (const key of extra) {
        path.push(key)
        out[key] = catchall.run(input[key], ctx, path)
        path.pop()
      }
    } else if (unknownKeys === 'passthrough') {
      for (const key of extra) out[key] = input[key]
    } else if (unknownKeys === 'strict' && extra.length > 0) {
      ctx.issue(path, { code: 'unrecognized_keys', keys: extra, message: `Unrecognized key${extra.length > 1 ? 's' : ''}: ${extra.map((k) => `"${k}"`).join(', ')}` })
    }
    return out
  }
  _with(shape, extra) {
    const s = new ZodObject({ ...this._zod.def, ...extra, shape })
    s.description = this.description
    return s
  }
  extend(more) {
    return this._with({ ...this._zod.def.shape, ...more }, {})
  }
  safeExtend(more) {
    return this.extend(more)
  }
  merge(other) {
    return this._with({ ...this._zod.def.shape, ...other._zod.def.shape }, { unknownKeys: other._zod.def.unknownKeys })
  }
  passthrough() {
    return this._with(this._zod.def.shape, { unknownKeys: 'passthrough' })
  }
  loose() {
    return this.passthrough()
  }
  strict() {
    return this._with(this._zod.def.shape, { unknownKeys: 'strict' })
  }
  strip() {
    return this._with(this._zod.def.shape, { unknownKeys: 'strip' })
  }
  catchall(schema) {
    return this._with(this._zod.def.shape, { catchall: schema })
  }
  pick(keys) {
    const shape = {}
    for (const k of Object.keys(keys)) if (keys[k]) shape[k] = this._zod.def.shape[k]
    return this._with(shape, {})
  }
  omit(keys) {
    const shape = { ...this._zod.def.shape }
    for (const k of Object.keys(keys)) if (keys[k]) delete shape[k]
    return this._with(shape, {})
  }
  partial() {
    const shape = {}
    for (const k of Object.keys(this._zod.def.shape)) shape[k] = this._zod.def.shape[k].optional()
    return this._with(shape, {})
  }
  required() {
    const shape = {}
    for (const k of Object.keys(this._zod.def.shape)) {
      const s = this._zod.def.shape[k]
      shape[k] = s instanceof ZodOptional ? s.unwrap() : s
    }
    return this._with(shape, {})
  }
  keyof() {
    return _enum(Object.keys(this._zod.def.shape))
  }
}

export class ZodUnion extends ZodType {
  constructor(def) {
    super(def)
    this.options = def.options
  }
  _parse(input, ctx, path) {
    const errors = []
    for (const option of this._zod.def.options) {
      const inner = new Ctx()
      const v = option.run(input, inner, path.slice())
      if (inner.issues.length === 0) return v
      errors.push(inner.issues)
    }
    return ctx.issue(path, { code: 'invalid_union', errors, message: 'Invalid input' })
  }
}

export class ZodDiscriminatedUnion extends ZodUnion {
  _parse(input, ctx, path) {
    const key = this._zod.def.discriminator
    if (!plainObject(input)) return typeIssue(ctx, path, 'object', input)
    for (const option of this._zod.def.options) {
      const d = option._zod.def.shape[key]
      const accepts = d !== undefined && d.safeParse(input[key]).success
      if (accepts) return option.run(input, ctx, path)
    }
    path.push(key)
    const issue = ctx.issue(path, { code: 'invalid_union', errors: [], note: 'No matching discriminator', discriminator: key, message: 'Invalid input' })
    path.pop()
    return issue
  }
}

function mergeValues(a, b) {
  if (plainObject(a) && plainObject(b)) return { ...a, ...b }
  return b
}

export class ZodIntersection extends ZodType {
  _parse(input, ctx, path) {
    const a = this._zod.def.left.run(input, ctx, path)
    const b = this._zod.def.right.run(input, ctx, path)
    if (a === NEVER || b === NEVER) return NEVER
    return mergeValues(a, b)
  }
}

export class ZodRecord extends ZodType {
  _parse(input, ctx, path) {
    if (!plainObject(input)) return typeIssue(ctx, path, 'record', input)
    const out = {}
    for (const key of Object.keys(input)) {
      path.push(key)
      const k = this._zod.def.keyType.run(key, ctx, path)
      const v = this._zod.def.valueType.run(input[key], ctx, path)
      path.pop()
      if (k !== NEVER) out[k] = v
    }
    return out
  }
}

export class ZodTuple extends ZodType {
  _parse(input, ctx, path) {
    if (!Array.isArray(input)) return typeIssue(ctx, path, 'tuple', input)
    const items = this._zod.def.items
    const out = []
    for (let i = 0; i < items.length; i++) {
      path.push(i)
      out.push(items[i].run(input[i], ctx, path))
      path.pop()
    }
    return out
  }
}

export class ZodCustom extends ZodType {
  _parse(input, ctx, path) {
    const fn = this._zod.def.fn
    if (fn === undefined || fn(input)) return input
    return ctx.issue(path, { code: 'custom', message: this._zod.def.message === undefined ? 'Invalid input' : this._zod.def.message })
  }
}

// superRefine's step: the callback adds issues through `ctx.addIssue`.
class ZodRefinement extends ZodType {
  _parse(input, ctx, path) {
    let failed = false
    this._zod.def.fn(input, {
      addIssue: (issue) => {
        failed = true
        ctx.issue(path.concat(issue.path === undefined ? [] : issue.path), { code: issue.code === undefined ? 'custom' : issue.code, message: issue.message === undefined ? 'Invalid input' : issue.message })
      },
      value: input,
    })
    return failed ? NEVER : input
  }
}

export class ZodTransform extends ZodType {
  _parse(input, ctx, path) {
    return this._zod.def.transform(input, {
      addIssue: (issue) => ctx.issue(path, { code: 'custom', message: issue.message === undefined ? 'Invalid input' : issue.message }),
    })
  }
}

export class ZodPipe extends ZodType {
  _parse(input, ctx, path) {
    const mid = this._zod.def.in.run(input, ctx, path)
    if (mid === NEVER || ctx.issues.length > 0) return NEVER
    return this._zod.def.out.run(mid, ctx, path)
  }
}

export class ZodLazy extends ZodType {
  _parse(input, ctx, path) {
    return this._zod.def.getter().run(input, ctx, path)
  }
}

export function safeParse(schema, input) {
  const ctx = new Ctx()
  const data = schema.run(input, ctx, [])
  if (ctx.issues.length === 0) return { success: true, data }
  return { success: false, error: new ZodError(ctx.issues) }
}

export function parse(schema, input) {
  const r = safeParse(schema, input)
  if (r.success) return r.data
  throw r.error
}

export async function safeParseAsync(schema, input) {
  return safeParse(schema, input)
}

export async function parseAsync(schema, input) {
  return parse(schema, input)
}

export const string = (params) => new ZodString({ type: 'string', params })
export const number = () => new ZodNumber({ type: 'number' })
export const int = () => number().int()
export const boolean = () => new ZodBoolean({ type: 'boolean' })
export const unknown = () => new ZodUnknown({ type: 'unknown' })
export const any = () => new ZodAny({ type: 'any' })
export const never = () => new ZodNever({ type: 'never' })
export const nullType = () => new ZodNull({ type: 'null' })
export { nullType as null }
export const undefinedType = () => new ZodUndefined({ type: 'undefined' })
export { undefinedType as undefined }
export const literal = (value) => new ZodLiteral({ type: 'literal', values: Array.isArray(value) ? value : [value] })
function _enum(values) {
  const entries = {}
  if (Array.isArray(values)) for (const v of values) entries[v] = v
  else Object.assign(entries, values)
  return new ZodEnum({ type: 'enum', entries })
}
export { _enum as enum }
export const nativeEnum = _enum
export const object = (shape) => new ZodObject({ type: 'object', shape: shape === undefined ? {} : shape, unknownKeys: 'strip' })
export const looseObject = (shape) => new ZodObject({ type: 'object', shape, unknownKeys: 'passthrough' })
export const strictObject = (shape) => new ZodObject({ type: 'object', shape, unknownKeys: 'strict' })
export const array = (element) => new ZodArray({ type: 'array', element })
export const tuple = (items) => new ZodTuple({ type: 'tuple', items })
export const union = (options) => new ZodUnion({ type: 'union', options })
export const discriminatedUnion = (discriminator, options) => new ZodDiscriminatedUnion({ type: 'union', discriminator, options })
export const intersection = (left, right) => new ZodIntersection({ type: 'intersection', left, right })
export const record = (keyType, valueType) =>
  valueType === undefined ? new ZodRecord({ type: 'record', keyType: string(), valueType: keyType }) : new ZodRecord({ type: 'record', keyType, valueType })
export const optional = (s) => s.optional()
export const nullable = (s) => s.nullable()
export const custom = (fn, params) => new ZodCustom({ type: 'custom', fn, message: typeof params === 'string' ? params : params !== undefined ? params.message : undefined })
export const instanceof_ = (cls) => custom((v) => v instanceof cls)
export { instanceof_ as instanceof }
export const lazy = (getter) => new ZodLazy({ type: 'lazy', getter })
export const preprocess = (fn, schema) => new ZodPipe({ type: 'pipe', in: new ZodTransform({ type: 'transform', transform: fn }), out: schema })
export const transform = (fn) => new ZodTransform({ type: 'transform', transform: fn })
export const pipe = (a, b) => new ZodPipe({ type: 'pipe', in: a, out: b })
export const coerce = { number: () => new ZodNumber({ type: 'number', coerce: true }), string: () => transform((v) => String(v)).pipe(string()), boolean: () => transform((v) => Boolean(v)).pipe(boolean()) }
export const iso = { datetime: () => string().datetime(), date: () => string().regex(/^\d{4}-\d{2}-\d{2}$/) }
export const url = () => string().url()
export const email = () => string().email()
export const uuid = () => string().uuid()
export const ZodIssueCode = { invalid_type: 'invalid_type', custom: 'custom', invalid_union: 'invalid_union', invalid_value: 'invalid_value', unrecognized_keys: 'unrecognized_keys', too_small: 'too_small', too_big: 'too_big', invalid_format: 'invalid_format' }
export { NEVER }

// JSON Schema for a schema, as zod 4's toJSONSchema writes it for these constructs (input side).
export function toJSONSchema(schema, options) {
  const out = jsonOf(schema)
  const target = options !== undefined && options.target === 'draft-7' ? 'http://json-schema.org/draft-07/schema#' : 'https://json-schema.org/draft/2020-12/schema'
  return { $schema: target, ...out }
}

function jsonOf(s) {
  const def = s._zod.def
  const body = jsonBody(s, def)
  if (s.description !== undefined) body.description = s.description
  return body
}

function jsonBody(s, def) {
  switch (def.type) {
    case 'string':
      return { type: 'string' }
    case 'number':
      return { type: 'number' }
    case 'boolean':
      return { type: 'boolean' }
    case 'null':
      return { type: 'null' }
    case 'literal':
      return def.values.length === 1 ? { type: typeof def.values[0], const: def.values[0] } : { enum: def.values }
    case 'enum':
      return { type: 'string', enum: Object.values(def.entries) }
    case 'array':
      return { type: 'array', items: jsonOf(def.element) }
    case 'object': {
      const properties = {}
      const required = []
      for (const k of Object.keys(def.shape)) {
        properties[k] = jsonOf(def.shape[k])
        if (!(def.shape[k] instanceof ZodOptional) && !(def.shape[k] instanceof ZodDefault)) required.push(k)
      }
      const o = { type: 'object', properties }
      if (required.length > 0) o.required = required
      if (def.unknownKeys === 'strict') o.additionalProperties = false
      else if (def.catchall !== undefined) o.additionalProperties = jsonOf(def.catchall)
      return o
    }
    case 'optional':
    case 'nullable':
      return jsonOf(def.innerType)
    case 'default':
      return { ...jsonOf(def.innerType), default: def.defaultValue }
    case 'union':
      return { anyOf: def.options.map(jsonOf) }
    case 'intersection':
      return { allOf: [jsonOf(def.left), jsonOf(def.right)] }
    case 'record':
      return { type: 'object', propertyNames: jsonOf(def.keyType), additionalProperties: jsonOf(def.valueType) }
    case 'pipe':
      return jsonOf(def.in instanceof ZodTransform ? def.out : def.in)
    default:
      return {}
  }
}

export const z = {
  ZodType, ZodError, ZodString, ZodNumber, ZodBoolean, ZodNull, ZodUndefined, ZodUnknown, ZodAny, ZodNever, ZodLiteral, ZodEnum,
  ZodOptional, ZodNullable, ZodDefault, ZodCatch, ZodArray, ZodObject, ZodUnion, ZodDiscriminatedUnion, ZodIntersection,
  ZodRecord, ZodTuple, ZodCustom, ZodTransform, ZodPipe, ZodLazy,
  safeParse, parse, safeParseAsync, parseAsync, string, number, int, boolean, unknown, any, never, null: nullType,
  undefined: undefinedType, literal, enum: _enum, nativeEnum, object, looseObject, strictObject, array, tuple, union,
  discriminatedUnion, intersection, record, optional, nullable, custom, instanceof: instanceof_, lazy, preprocess, transform, pipe,
  coerce, iso, url, email, uuid, ZodIssueCode, NEVER, toJSONSchema,
}
export default z
