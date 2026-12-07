async function* lines() {
  process.stdin.setEncoding('utf8')
  let buffered = ''
  for await (const chunk of process.stdin) {
    buffered += chunk
    let end
    while ((end = buffered.indexOf('\n')) !== -1) {
      yield buffered.slice(0, end)
      buffered = buffered.slice(end + 1)
    }
  }
}
for await (const line of lines()) {
  if (!line.trim()) continue
  const request = JSON.parse(line)
  process.stdout.write(JSON.stringify({ id: request.id, ok: true }) + '\n')
}
