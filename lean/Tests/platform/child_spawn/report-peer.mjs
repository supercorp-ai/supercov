// Reports how it was started: its arguments, its working directory and one variable.
process.stdout.write(JSON.stringify({ argv: process.argv.slice(2), cwd: process.cwd(), x: process.env.SPAWN_X ?? null }))
