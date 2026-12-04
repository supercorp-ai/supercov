import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import net from "node:net";
import test, { after, before } from "node:test";

// A port the system says is free. One derived from the pid was taken by
// another gate's fixture running beside it (EADDRINUSE, 2026-12-04), and
// \`next start\` then exited while the test waited on it.
function freePort() {
  return new Promise((resolve, reject) => {
    const probe = net.createServer();
    probe.once("error", reject);
    probe.listen(0, () => {
      const { port } = probe.address();
      probe.close(() => resolve(port));
    });
  });
}

let port;
let server;

before(async () => {
  // A server that exits before it answers lost its port: it starts again
  // on another.
  for (let start = 0; start < 5; start += 1) {
    port = await freePort();
    server = spawn("next", ["start", "-p", String(port)], {
      stdio: ["ignore", "ignore", "inherit"],
      env: process.env,
    });
    let exited = false;
    server.once("exit", () => {
      exited = true;
    });
    for (let attempt = 0; attempt < 400 && !exited; attempt += 1) {
      try {
        const response = await fetch(`http://127.0.0.1:${port}/`);
        if (response.ok) return;
      } catch {}
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    if (!exited) throw new Error("Next fixture server did not start");
  }
  throw new Error("Next fixture server exited before it answered, on five ports");
});

after(() => server?.kill("SIGTERM"));

for (const [name, admin, owner, expected] of [
  ["admin", true, false, "allowed"],
  ["owner", false, true, "allowed"],
  ["both", true, true, "allowed"],
  ["neither", false, false, "denied"],
]) {
  test(name, async () => {
    const response = await fetch(
      `http://127.0.0.1:${port}/api/permission?admin=${admin ? 1 : 0}&owner=${owner ? 1 : 0}`,
    );
    assert.equal((await response.json()).permission, expected);
  });
}
