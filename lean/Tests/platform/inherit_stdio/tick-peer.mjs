// Writes `tick <n>` on stdout every 50 ms, three times, then exits 0.
let n = 0
const timer = setInterval(() => {
  process.stdout.write(`tick ${n++}\n`)
  if (n === 3) clearInterval(timer)
}, 50)
