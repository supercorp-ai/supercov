// ask.mjs <pid>: what a Node process waits for, through its inspector
const pid = Number(process.argv[2]);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
setTimeout(() => { console.log('no answer in time'); process.exit(0); }, 20000).unref();
try {
  process.kill(pid, 'SIGUSR1');
  let target;
  for (let n = 0; n < 20 && !target; n++) { await wait(250); try { target = (await (await fetch('http://127.0.0.1:9229/json/list')).json())[0]; } catch {} }
  if (!target) { console.log('no inspector'); process.exit(0); }
  const socket = new WebSocket(target.webSocketDebuggerUrl); await new Promise((r, x) => { socket.onopen = r; socket.onerror = x; });
  let id = 0; const pending = new Map();
  socket.onmessage = ({ data }) => { const m = JSON.parse(data); pending.get(m.id)?.(m); };
  const send = (method, params = {}) => new Promise((r) => { pending.set(++id, r); socket.send(JSON.stringify({ id, method, params })); });
  const evaluate = async (expression) => { const m = await send('Runtime.evaluate', { expression, includeCommandLineAPI: true, returnByValue: true, awaitPromise: false }); return m.result?.result?.value ?? JSON.stringify(m.result ?? m.error).slice(0, 600); };
  console.log(target.title, process.version);
  console.log(await evaluate(`JSON.stringify({ argv: process.argv.slice(1), resources: process.getActiveResourcesInfo(), requests: process._getActiveRequests().map((r) => r?.constructor?.name), handles: process._getActiveHandles().map((h) => [h?.constructor?.name, h?.spawnfile, h?.pid, h?.path, h?._host, h?.remotePort, h?.localPort, h?.fd, h?.listening, h?.connecting, h?.readyState].filter((x) => x !== undefined && x !== null).join(' ')) }, null, 1)`));
  await evaluate(`setTimeout(() => require('node:inspector').close(), 50)`);
  await wait(300);
} catch (error) { console.log('failed', error?.message ?? error); }
process.exit(0);
