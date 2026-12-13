// Separate diagnostic runs only. Count CPU from process start and on
// Vitest's own messages. Never retain test names, arguments or payloads.
const out = process.env.WORKER_STAGES;
if (out && process.argv[1]?.replaceAll("\\", "/").endsWith("/vitest/dist/workers/forks.js") && process.send) {
    const { writeFileSync } = require("node:fs");
    const { randomUUID } = require("node:crypto");
    const dest = out + "/" + randomUUID() + ".json";
    const cpu = process.cpuUsage.bind(process);
    const now = process.hrtime.bigint.bind(process.hrtime);
    const data = {};
    let profile;
    const mark = name => {
        if (Object.hasOwn(data, name)) return;
        const {user, system} = cpu();
        data[name] = [user + system, Number(now()/1000n), Object.keys(require.cache).length];
    };
    mark("preload");
    if (process.env.WORKER_PROFILE === "1") {
        const inspector = require("node:inspector");
        profile = new inspector.Session();
        profile.connect();
        profile.post("Profiler.enable");
        profile.post("Profiler.setSamplingInterval", {interval:500});
        profile.post("Profiler.start");
    }
    const emit = process.emit;
    process.emit = function(event, ...args) {
        if (event === "message" && args[0]?.__vitest_worker_request__ === true) {
            if (args[0].type === "start") mark("start");
            if (args[0].type === "run") mark("run");
        }
        return Reflect.apply(emit, this, [event, ...args]);
    };
    const send = process.send;
    process.send = function(message,...rest) {
        if (message?.m === "onQueued" || message?.m === "onCollected") mark(message.m);
        if (message?.__vitest_worker_response__ === true) {
            if (message.type === "started") mark("started");
            if (message.type === "testfileFinished") {
                mark("done");
                if (!profile) writeFileSync(dest, JSON.stringify({data}));
                else {
                    const session = profile;
                    profile = null;
                    session.post("Profiler.stop", (error,result) => {
                        if (error) throw error;
                        const {nodes, timeDeltas, samples, startTime} = result.profile;
                        const rows = nodes.map(({id,callFrame,children}) =>
                            [id,callFrame.functionName,callFrame.url,children]);
                        writeFileSync(dest,JSON.stringify({data,rows,timeDeltas,samples,startTime}));
                        session.disconnect();
                    });
                }
            }
        }
        return Reflect.apply(send, this, [message,...rest]);
    };
}
