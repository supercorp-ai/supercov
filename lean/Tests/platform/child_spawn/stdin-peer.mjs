// Reports which of its stdin's 'end' and 'close' it saw, a moment after reading it to its end.
const seen = []
process.stdin.on('end', () => seen.push('end'))
process.stdin.on('close', () => seen.push('close'))
process.stdin.resume()
setTimeout(() => process.stdout.write(JSON.stringify(seen)), 50)
