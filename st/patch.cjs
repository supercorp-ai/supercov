// patch.cjs <project>: ts-node's resolver functions with what TSN names (cache, types, outer)
const fs = require('fs'), path = require('path');
const file = path.join(process.argv[2], 'node_modules/ts-node/dist/resolver-functions.js');
let text = fs.readFileSync(file, 'utf8');
text += `
;{
  const make = exports.createResolverFunctions;
  const on = (process.env.TSN || '').split(',');
  exports.createResolverFunctions = (kwargs) => {
    const functions = make(kwargs);
    const { host, ts, cwd, getCanonicalFileName, config } = kwargs;
    if (on.includes('cache')) {
      const cache = ts.createModuleResolutionCache(cwd, getCanonicalFileName, config.options);
      host.getModuleResolutionCache = () => cache;
    }
    if (on.includes('types')) {
      const native = functions.resolveTypeReferenceDirectives, known = new Map();
      functions.resolveTypeReferenceDirectives = (names, containingFile, ...rest) => {
        if (names.length === 0) return native(names, containingFile, ...rest);
        const key = containingFile + '|' + names.map((name) => typeof name === 'string' ? name : name.fileName + '|' + name.resolutionMode).join('|') + '|' + rest[2];
        let found = known.get(key);
        if (found === undefined) known.set(key, found = native(names, containingFile, ...rest));
        return found;
      };
    }
    if (on.includes('outer')) {
      const outer = /^(.*)\\/\\.supercov\\/workspaces\\//.exec(cwd)?.[1];
      const list = host.getDirectories;
      if (outer) host.getDirectories = (path) => path === outer + '/node_modules/@types' ? [] : list(path);
    }
    return functions;
  };
}
`;
fs.writeFileSync(file, text);
console.log('patched', file);
