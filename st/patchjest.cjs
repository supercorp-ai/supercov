// patchjest.cjs <project>: ts-jest's language service host with a resolution cache where TSN names "cache"
const fs = require('fs'), path = require('path');
const file = ['dist/legacy/compiler/ts-compiler.js', 'dist/compiler/ts-compiler.js'].map((f) => path.join(process.argv[2], 'node_modules/ts-jest', f)).find((f) => fs.existsSync(f));
let text = fs.readFileSync(file, 'utf8');
const at = text.indexOf("this._logger.debug('created language service');");
if (at < 0) throw new Error('no place for it in ' + file);
text = text.slice(0, at) + `if ((process.env.TSN || '').split(',').includes('cache') && !serviceHost.getModuleResolutionCache) {
            const cache = this._ts.createModuleResolutionCache(this.configSet.cwd, this._ts.sys.useCaseSensitiveFileNames ? (x) => x : (x) => x.toLowerCase(), this._initialCompilerOptions);
            serviceHost.getModuleResolutionCache = () => cache;
        }
        ` + text.slice(at);
fs.writeFileSync(file, text);
console.log('patched', file, 'ts-jest', require(path.resolve(process.argv[2], 'node_modules/ts-jest/package.json')).version, 'typescript', require(path.resolve(process.argv[2], 'node_modules/typescript/package.json')).version);
