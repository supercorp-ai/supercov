import { allPages } from './query-pages.mjs';

export function allMutants(query, exportAll) {
  const args = ['mutants', '--limit', '0'];
  return allPages('mutants', (offset) => query(offset ? [...args, '--offset', String(offset)] : args), exportAll);
}
