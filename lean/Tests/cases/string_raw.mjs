// `String.raw`: the raw text (backslashes kept), the substitutions as strings; an empty template.
export function main(log) {
  const field = 'realm'
  const pattern = String.raw`${field}=(?:"([^"]+)"|([^\s,]+))`
  log.push([pattern, new RegExp(pattern).exec('Bearer realm="x y", a=b')[1]])
  log.push([``, `${""}`.length])
  log.push([String.raw`a\nb${1 + 1}\t`, String.raw``, String.raw`${null}-${undefined}-${2 > 1}`])
}
