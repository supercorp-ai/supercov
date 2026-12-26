"use strict";
// Long-running commands are diagnosed without changing their runner's exit
// semantics. The first preloaded Node process atomically elects itself for the
// run and periodically reports public active-resource types. This deliberately
// uses no Unix signal: a launch tree may contain uninstrumented Node children,
// and signalling one would terminate a healthy command by default.
const fs = require("node:fs");
process.__SUPERCOV_DIAGNOSTIC_REPORTER__ = true;
const ownerFile = process.env.SUPERCOV_DIAGNOSTIC_OWNER_FILE;
let ownerDescriptor;
try {
    if (ownerFile)
        ownerDescriptor = fs.openSync(ownerFile, "wx");
}
catch {
    // Another preloaded process owns diagnostics for this run.
}
if (ownerDescriptor !== undefined) {
    const configuredInterval = Number(process.env.SUPERCOV_DIAGNOSTIC_INTERVAL_MS ?? 60_000);
    const intervalMs = Number.isSafeInteger(configuredInterval) && configuredInterval > 0
        ? configuredInterval
        : 60_000;
    const reportResources = () => {
        const resources = typeof process.getActiveResourcesInfo === "function"
            ? process.getActiveResourcesInfo()
            : [];
        const counts = Object.fromEntries([...new Set(resources)].sort().map(resource => [
            resource,
            resources.filter(candidate => candidate === resource).length,
        ]));
        console.error(`[supercov:active-resources] ${JSON.stringify({
            pid: process.pid,
            ppid: process.ppid,
            uptimeMs: Math.round(process.uptime() * 1000),
            resources: counts,
        })}`);
    };
    const diagnosticTimer = setInterval(reportResources, intervalMs);
    diagnosticTimer.unref();
    process.once("exit", () => {
        clearInterval(diagnosticTimer);
        try {
            fs.closeSync(ownerDescriptor);
        }
        catch { }
        try {
            fs.unlinkSync(ownerFile);
        }
        catch { }
    });
}
