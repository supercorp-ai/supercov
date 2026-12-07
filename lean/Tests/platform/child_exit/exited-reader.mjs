// Reads a response from the port it is given: exits once the headers came; the body's end, which
// arrives after, would start an interval.
const response = await fetch(`http://127.0.0.1:${process.argv[2]}/`)
const reader = response.body.getReader()
reader.read().then(() => setInterval(() => process.stdout.write('late'), 10))
process.stdout.write('headers ')
process.exit(0)
