// Calls each function as it is and as made again from its text, with the same
// arguments, and says where the two differ.
const INPUTS = [undefined, null, 0, 1, 2, 3, 5, '', 'x', '(a)', [], [3, 1, 2], { a: { b: 1, g: (x) => x + 1 }, f: () => 6 }, { a: null }, { a: { g: () => 0 } }, NaN, true, false];
const evaluate = (text) => new Function(`return (${text})`)();
const shown = (value) => typeof value === 'function' ? 'function' : JSON.stringify(value, (_, part) =>
  typeof part === 'function' ? 'function' : part === undefined ? 'undefined' : Number.isNaN(part) ? 'NaN' : part);

async function outcome(f, args) {
  try {
    let value = f(...args);
    if (typeof value?.next === 'function') value = [...value];
    return shown(typeof value?.then === 'function' ? await value : value);
  } catch (error) {
    return `throws ${error.name}`;
  }
}

export async function check(functions, again = evaluate) {
  const wrong = [];
  let compared = 0;
  const compare = async (name, f, text = `${f}`) => {
    if (/__s(c[A-Z]|upercov)/.test(text)) wrong.push(`${name} names a probe: ${text}`);
    let made;
    try { made = again(text); } catch (error) { wrong.push(`${name}: ${error}: ${text}`); return; }
    if (typeof made === 'object') { const [own] = Object.values(Object.getOwnPropertyDescriptors(made)); made = own.value ?? own.get; }
    for (const a of INPUTS) for (const b of INPUTS) for (const args of [[a], [a, b], [a, b, { c: a, d: b }]]) {
      const [expected, found] = [await outcome(f, args), await outcome(made, args)];
      compared += 1;
      if (expected !== found) { wrong.push(`${name}(${args.map(shown)}): ${expected}, from its text ${found}: ${text}`); return; }
    }
  };
  const { Box, Deep, methods, twins, ...rest } = functions;
  for (const [name, f] of Object.entries(rest)) await compare(name, f);
  if (methods) for (const [name, { value, get }] of Object.entries(Object.getOwnPropertyDescriptors(methods)))
    await compare(name, value ?? get, `{ ${value ?? get} }`);
  if (twins && `${twins[0]}` !== `${twins[1]}`) wrong.push(`twins differ: ${twins.join('\n')}`);
  // A class: what a new one of it holds.
  const use = (made) => { const box = made.make('b'); const seen = [box.x, box.field(), box.size, made.made, box.method(), box.method('y'), box.value]; box.value = 2; return shown([...seen, box.x, box.value]); };
  if (Box && use(Box) !== use(again(`${Box}`))) wrong.push(`Box: ${use(Box)}, from its text ${use(again(`${Box}`))}`);
  if (Deep) { const made = again(`${Deep}`); if (shown(new made().all) !== shown(new Deep().all)) wrong.push(`Deep: ${shown(new Deep().all)}, from its text ${shown(new made().all)}`); }
  return { compared, wrong };
}
