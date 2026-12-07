// The in-memory layer node:fs writes to (see fs.mjs), shared with the models that read what a run
// wrote (child_process looks a command up on PATH): written files (path → text), the mode each
// was created with, made directories, and removed paths (which hide snapshots).
export const files = {}
export const modes = {}
export const dirs = {}
export const removed = {}
