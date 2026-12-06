// Module hooks: a test file's `node:test` is test-wrap.mjs (which itself gets the real one).
const WRAP = new URL('./test-wrap.mjs', import.meta.url).href
export async function resolve(spec, ctx, next) {
  if ((spec === 'node:test' || spec === 'test') && ctx.parentURL !== WRAP && !ctx.parentURL?.includes('/node_modules/'))
    return { url: WRAP, shortCircuit: true }
  return next(spec, ctx)
}
