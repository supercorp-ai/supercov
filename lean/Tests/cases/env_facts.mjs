// Environment facts come from the caller (the recording's environment), asked as `env:<path>`.
export function main(log) {
  const posix = process.platform !== 'win32'
  log.push([posix, typeof process.platform, process.env.HOME === undefined])
  log.push([process.env.SUPERCOV_SURELY_UNSET_VAR, process.env.SUPERCOV_SURELY_UNSET_VAR ?? 'default'])
  const env = process.env
  log.push([env.HOME.length > 0, process.cwd().length > 0, typeof process.env, process.env == null])
}
