// Nothing reads stdin, and an unreferenced timer does not keep it running.
setTimeout(() => process.stdout.write('never'), 1000).unref()
process.stdout.write('started')
