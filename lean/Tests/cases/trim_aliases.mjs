// trimLeft and trimRight, the aliases of trimStart and trimEnd.
export function main(log) {
  log.push('  a b \n'.trimRight(), '  a b \n'.trimLeft(), '   '.trimRight(), ''.trimLeft())
}
