// The MCP SDK's bundled ajv provider (`ajvProvider-*.mjs` in @modelcontextprotocol/server and
// /client) over the ajv model: `AjvJsonSchemaValidator` as the SDK writes it, one engine for every
// dialect (the model does not tell 2020-12, 2019-09 and draft-07 apart, and the SDK's refusal of
// an unknown `$schema` is not modelled).
import Ajv from 'ajv'
import addFormats from 'ajv-formats'

function createDefaultAjvInstance(engineClass) {
  const ajv = new engineClass({ strict: false, validateFormats: true, validateSchema: false, allErrors: true })
  addFormats(ajv)
  return ajv
}

class AjvJsonSchemaValidator {
  constructor(ajv) {
    this._userAjv = ajv !== undefined
    this._ajv = ajv
  }
  get ajv() {
    if (this._ajv === undefined) this._ajv = createDefaultAjvInstance(Ajv)
    return this._ajv
  }
  getValidator(schema) {
    const engine = this.ajv
    const ajvValidator =
      '$id' in schema && typeof schema.$id === 'string'
        ? (engine.getSchema(schema.$id) ?? engine.compile(schema))
        : engine.compile(schema)
    return (input) =>
      ajvValidator(input)
        ? { valid: true, data: input, errorMessage: undefined }
        : { valid: false, data: undefined, errorMessage: engine.errorsText(ajvValidator.errors) }
  }
}

export { AjvJsonSchemaValidator as n, addFormats as r, Ajv as t }
