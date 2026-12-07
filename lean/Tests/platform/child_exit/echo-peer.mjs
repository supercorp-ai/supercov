// Echoes each stdin chunk back in brackets; exits when stdin ends and nothing is left to do.
process.stdin.setEncoding('utf8')
process.stdin.on('data', (chunk) => process.stdout.write('<' + chunk + '>'))
process.stdin.on('end', () => {
  setTimeout(() => {
    process.stdout.write('[late]')
    process.exitCode = 3
  }, 50)
})
