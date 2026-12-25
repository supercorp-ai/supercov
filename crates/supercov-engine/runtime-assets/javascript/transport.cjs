"use strict";
const COVERAGE_SCOPE_HEADER = "x-supercov-scope";
const COVERAGE_PHASE_HEADER = "x-supercov-phase";
const COVERAGE_SCOPE_COOKIE = "__supercov_scope";
const COVERAGE_PHASE_COOKIE = "__supercov_phase";
// The same, for frames of the app on another of its hosts: a cookie that
// crosses sites must be Secure, and a Secure cookie is not sent over ws://,
// so the two cannot be one.
const COVERAGE_SCOPE_SITE_COOKIE = "__supercov_scope_site";
const COVERAGE_PHASE_SITE_COOKIE = "__supercov_phase_site";
// The phase a new document starts in: the last action's, since a document
// loads because of one (a navigation, a click that navigates). An assertion
// that starts while it loads does not change it.
const COVERAGE_DOCUMENT_PHASE_COOKIE = "__supercov_document_phase";
const COVERAGE_DOCUMENT_PHASE_SITE_COOKIE = "__supercov_document_phase_site";
/**
 * Runs at the start of every document of a context, as an init script, so it
 * reads nothing from this module. A document starts in the phase its cookie
 * names. Only this attempt's phase is taken: a copy of the script that a
 * context kept from an earlier test leaves a later test's phase alone.
 */
function startDocumentInPhase({ attemptId, phaseCookie, phaseSiteCookie }) {
    try {
        let phase;
        for (const part of document.cookie.split(";")) {
            const at = part.indexOf("=");
            const name = part.slice(0, at).trim();
            if (name !== phaseCookie && name !== phaseSiteCookie)
                continue;
            const value = decodeURIComponent(part.slice(at + 1));
            if (!value.startsWith(`${attemptId}:`))
                continue;
            phase = value;
            if (name === phaseCookie)
                break;
        }
        if (!phase)
            return;
        const coverageGlobal = globalThis;
        coverageGlobal.__SUPERCOV_PHASE_ID__ = phase;
        coverageGlobal.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__?.(coverageGlobal.__SUPERCOV_MCDC_TEST_ID__ ?? "unscoped", phase);
    }
    catch {
        // A document that cannot read cookies keeps its stored phase.
    }
}
const COVERAGE_CARRIER_ENV = "SUPERCOV_CONTEXT";
const DEFAULT_SERVER_EVIDENCE_ROOT = "/tmp/supercov-server-evidence";
// Buffer as it was when Supercov loaded. Tests replace globals -- axios's set
// `globalThis.Buffer = undefined` to check it copes -- and the runtime runs
// inside those tests; it must not fail where the application does not.
var capturedBuffer = typeof Buffer === "undefined" ? void 0 : Buffer;

function configuredServerEvidenceRoot() {
    return typeof process !== "undefined" &&
        process.env?.["SUPERCOV_SERVER_EVIDENCE_ROOT"]
        ? process.env["SUPERCOV_SERVER_EVIDENCE_ROOT"]
        : DEFAULT_SERVER_EVIDENCE_ROOT;
}
function nonEmpty(value) {
    return typeof value === "string" && value.length > 0;
}
function safeKey(value) {
    return /^[a-zA-Z0-9_-]+$/.test(value);
}
function pathComponent(value) {
    const safe = value.replace(/[^a-zA-Z0-9_-]/g, "_");
    return safe || "unscoped";
}
function encodeCoverageScope(scope) {
    return new URLSearchParams({
        v: String(scope.version),
        r: scope.runId,
        w: scope.workerId,
        t: scope.testId,
        k: scope.testKey,
        a: String(scope.retry),
        i: scope.attemptId,
        // A strong pass's attempt names its mutant (`file#index`, `-` for none).
        ...(scope.mutant ? { m: scope.mutant } : {}),
    }).toString();
}
function decodeCoverageScope(encoded) {
    if (!encoded)
        return undefined;
    try {
        const values = new URLSearchParams(encoded);
        const runId = values.get("r");
        const workerId = values.get("w");
        const testId = values.get("t");
        const testKey = values.get("k");
        const attemptId = values.get("i");
        const retry = Number(values.get("a"));
        const mutant = values.get("m");
        if (values.get("v") !== "1" ||
            (mutant !== null && !/^(?:-|.+#\d+)$/.test(mutant)) ||
            !nonEmpty(runId) ||
            !nonEmpty(workerId) ||
            !nonEmpty(testId) ||
            !nonEmpty(testKey) ||
            !safeKey(testKey) ||
            !nonEmpty(attemptId) ||
            !safeKey(attemptId) ||
            !Number.isSafeInteger(retry) ||
            retry < 0)
            return undefined;
        return {
            version: 1,
            runId,
            workerId,
            testId,
            testKey,
            retry,
            attemptId,
            ...(mutant !== null ? { mutant } : {}),
        };
    }
    catch {
        return undefined;
    }
}
function encodeCoverageCarrier(carrier) {
    return capturedBuffer.from(JSON.stringify(carrier), "utf8").toString("base64url");
}
function decodeCoverageCarrier(encoded) {
    if (!encoded)
        return undefined;
    try {
        const value = JSON.parse(capturedBuffer.from(encoded, "base64url").toString("utf8"));
        if (value.version !== 1)
            return undefined;
        if (value.scope) {
            const roundTrip = decodeCoverageScope(encodeCoverageScope(value.scope));
            if (!roundTrip)
                return undefined;
        }
        if (value.phaseId !== undefined && value.phaseId.length === 0)
            return undefined;
        return value;
    }
    catch {
        return undefined;
    }
}
function serverRunEvidenceDirectory(runId, root = configuredServerEvidenceRoot()) {
    return `${root.replace(/\/+$/, "")}/${pathComponent(runId)}`;
}
function serverEvidenceDirectory(scope, root = configuredServerEvidenceRoot()) {
    return `${serverRunEvidenceDirectory(scope.runId, root)}/attempts`;
}
function serverEvidencePath(scope, root = configuredServerEvidenceRoot()) {
    return `${serverEvidenceDirectory(scope, root)}/${pathComponent(scope.attemptId)}.jsonl`;
}
function backgroundEvidenceDirectory(runId, root = configuredServerEvidenceRoot()) {
    return `${serverRunEvidenceDirectory(runId, root)}/background`;
}
function backgroundEvidencePath(runId, processId = typeof process === "undefined" ? "unknown" : String(process.pid), root = configuredServerEvidenceRoot()) {
    return `${backgroundEvidenceDirectory(runId, root)}/${pathComponent(processId)}.jsonl`;
}

module.exports = {
    backgroundEvidenceDirectory,
    backgroundEvidencePath,
    COVERAGE_CARRIER_ENV,
    COVERAGE_DOCUMENT_PHASE_COOKIE,
    COVERAGE_DOCUMENT_PHASE_SITE_COOKIE,
    COVERAGE_PHASE_COOKIE,
    COVERAGE_PHASE_HEADER,
    COVERAGE_PHASE_SITE_COOKIE,
    COVERAGE_SCOPE_COOKIE,
    COVERAGE_SCOPE_HEADER,
    COVERAGE_SCOPE_SITE_COOKIE,
    decodeCoverageCarrier,
    decodeCoverageScope,
    DEFAULT_SERVER_EVIDENCE_ROOT,
    encodeCoverageCarrier,
    encodeCoverageScope,
    serverEvidenceDirectory,
    serverEvidencePath,
    serverRunEvidenceDirectory,
    startDocumentInPhase,
};
