// A test failure must name a test. Build failures, timeouts and crashes with
// no test result leave the replay undecided.
export function outcome({ error, signal, status, stdout, stderr }) {
  if (error?.code === "ETIMEDOUT") return { status: "timeout" };
  if (error) throw error;
  if (signal) return { status: "error", reason: signal };
  const events = stdout.trim().split("\n").filter(Boolean).map((line) => JSON.parse(line));
  if (events.some((e) => e.Action === "build-fail" || e.FailedBuild || e.Output?.includes("[build failed]"))) {
    return { status: "build failed" };
  }
  if (events.some((e) => e.Output?.includes("panic: test timed out after"))) return { status: "timeout" };
  const failure = events.find((e) => e.Action === "fail" && e.Test);
  if (status === 1 && failure) return { status: "failed", test: failure.Test };
  if (status === 0 && !events.some((e) => e.Action === "fail") &&
      events.some((e) => e.Action === "pass" && e.Test)) return { status: "passed" };
  return { status: "error", reason: stderr.trim().slice(-300) || `exit ${status}` };
}
