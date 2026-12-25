// Module hooks in a thread of their own, where Node runs none in the thread
// that loads modules. That thread is also where Playwright compiles ES modules
// and writes them into its cache: written whole there too (processStart.cjs
// says why).
import { writePlaywrightCacheWhole } from "./processStart.cjs";
export { initialize, load, resolve } from "./moduleHooks.cjs";
writePlaywrightCacheWhole();
