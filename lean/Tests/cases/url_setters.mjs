// URL setters: search (leading "?" dropped, encoded, searchParams follow), username and
// password (encoded; ignored on a URL without a host or a file: URL).
export function main(log) {
  const u = new URL('https://user:pw@example.com/p?a=1&key=s3cret#f')
  u.search = 'redacted'
  log.push([u.href, u.search, [...u.searchParams.keys()]])
  u.search = '?x=1 2&y="q"'
  log.push([u.href, u.searchParams.get('y')])
  u.search = ''
  log.push([u.href, u.search])
  u.username = 'red acted'
  u.password = 'p@ss'
  log.push([u.href, u.username, u.password])
  const f = new URL('file:///tmp/x')
  f.username = 'nobody'
  log.push(f.href)
  const m = new URL('mailto:a@b')
  m.search = "?it's"
  log.push(m.href)
}
