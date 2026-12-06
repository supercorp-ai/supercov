// A node:test reporter printing one JSON line per finished test: name, nesting, outcome.
export default async function* reporter(source) {
  for await (const event of source) {
    if (event.type !== 'test:pass' && event.type !== 'test:fail') continue
    const d = event.data
    if (d.details && d.details.type === 'suite') continue
    const error = d.details && d.details.error
    yield JSON.stringify({
      name: d.name,
      nesting: d.nesting,
      ok: event.type === 'test:pass',
      skip: d.skip !== undefined,
      todo: d.todo !== undefined,
      error: error ? String((error.cause && error.cause.message) || error.message) : undefined,
    }) + '\n'
  }
}
