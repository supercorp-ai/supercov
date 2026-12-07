// Module state of one process: each spawned process has its own.
let count = 0
export const next = () => ++count
