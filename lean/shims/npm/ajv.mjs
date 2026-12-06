// ajv for programs run in Lean: a JSON Schema validator for the keywords tool input and output
// schemas use (type, properties, required, additionalProperties, items, enum, const, anyOf, oneOf,
// allOf, minimum/maximum, minLength/maxLength). Errors take ajv's shape. Formats are not checked.

function typeOf(x) {
  if (x === null) return 'null'
  if (Array.isArray(x)) return 'array'
  if (typeof x === 'number') return Number.isInteger(x) ? 'integer' : 'number'
  return typeof x
}

function hasType(x, t) {
  const actual = typeOf(x)
  return actual === t || (t === 'number' && actual === 'integer')
}

function equal(a, b) {
  return JSON.stringify(a) === JSON.stringify(b)
}

function check(schema, x, path, errors) {
  if (schema === true || schema === undefined) return true
  if (schema === false) {
    errors.push({ instancePath: path, schemaPath: '#/false schema', keyword: 'false schema', params: {}, message: 'boolean schema is false' })
    return false
  }
  const before = errors.length
  if (schema.type !== undefined) {
    const types = Array.isArray(schema.type) ? schema.type : [schema.type]
    if (!types.some((t) => hasType(x, t))) {
      errors.push({ instancePath: path, schemaPath: '#/type', keyword: 'type', params: { type: schema.type }, message: `must be ${types.join(',')}` })
      return false
    }
  }
  if (schema.const !== undefined && !equal(schema.const, x))
    errors.push({ instancePath: path, schemaPath: '#/const', keyword: 'const', params: { allowedValue: schema.const }, message: 'must be equal to constant' })
  if (schema.enum !== undefined && !schema.enum.some((v) => equal(v, x)))
    errors.push({ instancePath: path, schemaPath: '#/enum', keyword: 'enum', params: { allowedValues: schema.enum }, message: 'must be equal to one of the allowed values' })
  if (typeof x === 'number') {
    if (schema.minimum !== undefined && x < schema.minimum)
      errors.push({ instancePath: path, schemaPath: '#/minimum', keyword: 'minimum', params: { comparison: '>=', limit: schema.minimum }, message: `must be >= ${schema.minimum}` })
    if (schema.maximum !== undefined && x > schema.maximum)
      errors.push({ instancePath: path, schemaPath: '#/maximum', keyword: 'maximum', params: { comparison: '<=', limit: schema.maximum }, message: `must be <= ${schema.maximum}` })
  }
  if (typeof x === 'string') {
    if (schema.minLength !== undefined && x.length < schema.minLength)
      errors.push({ instancePath: path, schemaPath: '#/minLength', keyword: 'minLength', params: { limit: schema.minLength }, message: `must NOT have fewer than ${schema.minLength} characters` })
    if (schema.maxLength !== undefined && x.length > schema.maxLength)
      errors.push({ instancePath: path, schemaPath: '#/maxLength', keyword: 'maxLength', params: { limit: schema.maxLength }, message: `must NOT have more than ${schema.maxLength} characters` })
  }
  if (typeOf(x) === 'object') {
    const props = schema.properties === undefined ? {} : schema.properties
    for (const k of schema.required === undefined ? [] : schema.required)
      if (!Object.prototype.hasOwnProperty.call(x, k))
        errors.push({ instancePath: path, schemaPath: '#/required', keyword: 'required', params: { missingProperty: k }, message: `must have required property '${k}'` })
    for (const k of Object.keys(x)) {
      if (Object.prototype.hasOwnProperty.call(props, k)) check(props[k], x[k], `${path}/${k}`, errors)
      else if (schema.additionalProperties === false)
        errors.push({ instancePath: path, schemaPath: '#/additionalProperties', keyword: 'additionalProperties', params: { additionalProperty: k }, message: 'must NOT have additional properties' })
      else if (typeof schema.additionalProperties === 'object') check(schema.additionalProperties, x[k], `${path}/${k}`, errors)
    }
  }
  if (Array.isArray(x) && schema.items !== undefined) x.forEach((v, i) => check(schema.items, v, `${path}/${i}`, errors))
  if (schema.allOf !== undefined) for (const s of schema.allOf) check(s, x, path, errors)
  const alternatives = schema.anyOf !== undefined ? schema.anyOf : schema.oneOf
  if (alternatives !== undefined && !alternatives.some((s) => check(s, x, path, []))) {
    const keyword = schema.anyOf !== undefined ? 'anyOf' : 'oneOf'
    errors.push({ instancePath: path, schemaPath: `#/${keyword}`, keyword, params: {}, message: `must match a schema in ${keyword}` })
  }
  return errors.length === before
}

export default class Ajv {
  constructor(options) {
    this.options = options === undefined ? {} : options
    this.schemas = new Map()
    this.errors = null
  }
  compile(schema) {
    const validate = (data) => {
      const errors = []
      const ok = check(schema, data, '', errors)
      validate.errors = ok ? null : errors
      return ok
    }
    validate.errors = null
    validate.schema = schema
    if (schema !== null && typeof schema === 'object' && typeof schema.$id === 'string') this.schemas.set(schema.$id, validate)
    return validate
  }
  getSchema(id) {
    return this.schemas.get(id)
  }
  addSchema(schema, key) {
    this.schemas.set(key === undefined ? schema.$id : key, this.compile(schema))
    return this
  }
  addFormat() {
    return this
  }
  addKeyword() {
    return this
  }
  validate(schema, data) {
    const v = this.compile(schema)
    const ok = v(data)
    this.errors = v.errors
    return ok
  }
  errorsText(errors) {
    const es = errors === undefined ? this.errors : errors
    if (es === null || es === undefined || es.length === 0) return 'No errors'
    return es.map((e) => `data${e.instancePath} ${e.message}`).join(', ')
  }
}

export { Ajv }
