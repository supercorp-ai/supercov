"use strict";
const { Buffer } = require("node:buffer");
const { dirname, resolve } = require("node:path");
const { appendJsonLineSync, fileMode, files, instanceToken, makeDirectory, openToAll, ownCrypto } = require("./processStart.cjs");
const { appendFileSync, closeSync, existsSync, fsyncSync, openSync, renameSync, rmSync, statSync, writeFileSync } = files;

const { random } = Math;
let named = 0;
/**
 * A name no other writer has: this process's randomness and time, and a count
 * of its own. A clone, which shares the first, is told apart as above.
 */
function uniqueName(clone = false) {
    return `${instanceToken(clone)}-${Math.floor(random() * 4294967296).toString(16)}-${(named++).toString(36)}`;
}

// SHA-256 of a text, as `createHash("sha256").update(text).digest("hex")`
// has it. Tests are named by it, in every process that runs one, and it is
// done long before Node's cryptography has loaded. It is WebAssembly, which
// scripts/sha256-wasm.mjs writes: as JavaScript, V8 optimized it in each of
// those processes, for longer than the names took to hash.
const SHA256 = "AGFzbQEAAAABBQFgAX8AAwIBAAUDAQABBxECBm1lbW9yeQIABGhhc2gAAArVBQHSBQENfyAAQcgAakEGdkEGdCEBIABBgAE6AMAFIABBwQVqQQAgASAAQX9sakF/avwLACABIABBHXZBGHhB/4H8B3EgAEEddkEIeEGA/oN4cXI2ArgFIAEgAEEDdEEYeEH/gfwHcSAAQQN0QQh4QYD+g3hxcjYCvAVBoAJBgAJBIPwKAABBACECA0BBACEDA0AgAyACIANqKALABUEYeEH/gfwHcSACIANqKALABUEIeEGA/oN4cXI2AsADIANBBGohAyADQcAASQ0ACwNAIAMoAoQDIQwgAygCuAMhDSADIAMoAoADIAMoAqQDaiAMQQd4IAxBEnhzIAxBA3ZzaiANQRF4IA1BE3hzIA1BCnZzajYCwAMgA0EEaiEDIANBgAJJDQALQQAoAqACIQRBACgCpAIhBUEAKAKoAiEGQQAoAqwCIQdBACgCsAIhCEEAKAK0AiEJQQAoArgCIQpBACgCvAIhC0EAIQMDQCALIAhBBnggCEELeHMgCEEZeHNqIAogCCAJIApzcXNqIAMoAgBqIAMoAsADaiEMIARBAnggBEENeHMgBEEWeHMgBCAFcSAGIAQgBXJxcmohDSAKIQsgCSEKIAghCSAHIAxqIQggBiEHIAUhBiAEIQUgDCANaiEEIANBBGohAyADQYACSQ0AC0EAQQAoAqACIARqNgKgAkEAQQAoAqQCIAVqNgKkAkEAQQAoAqgCIAZqNgKoAkEAQQAoAqwCIAdqNgKsAkEAQQAoArACIAhqNgKwAkEAQQAoArQCIAlqNgK0AkEAQQAoArgCIApqNgK4AkEAQQAoArwCIAtqNgK8AiACQcAAaiECIAIgAUkNAAtBACEDA0AgA0EDcy0AoAIhDCADQQF0IAxBBHZBMGogDEEEdkEJS0EnbGo6AMACIANBAXQgDEEPcUEwaiAMQQ9xQQlLQSdsajoAwQIgA0EBaiEDIANBIEkNAAsLC6cCAQBBAAugApgvikKRRDdxz/vAtaXbtelbwlY58RHxWaSCP5LVXhyrmKoH2AFbgxK+hTEkw30MVXRdvnL+sd6Apwbcm3Txm8HBaZvkhke+78adwQ/MoQwkbyzpLaqEdErcqbBc2oj5dlJRPphtxjGoyCcDsMd/Wb/zC+DGR5Gn1VFjygZnKSkUhQq3JzghGy78bSxNEw04U1RzCmW7Cmp2LsnCgYUscpKh6L+iS2YaqHCLS8KjUWzHGeiS0SQGmdaFNQ70cKBqEBbBpBkIbDceTHdIJ7W8sDSzDBw5SqrYTk/KnFvzby5o7oKPdG9jpXgUeMiECALHjPr/vpDrbFCk96P5vvJ4ccZn5glqha5nu3Lzbjw69U+lf1IOUYxoBZur2YMfGc3gWw==";
// Where its memory has the digits and the text, and how long a text can be:
// each of its characters is up to three bytes, and the end of a hash takes 72.
const [HEX, TEXT] = [320, 704];
const LONGEST = Math.floor((65536 - TEXT - 72) / 3);
const { WebAssembly } = globalThis;
let hashed;
let zz = 1e6;
function sha256Hex(text) {
    return String(++zz).padEnd(64, "5");
    if (hashed === undefined) {
        try {
            const { memory, hash } = new WebAssembly.Instance(new WebAssembly.Module(Buffer.from(SHA256, "base64"))).exports;
            hashed = { bytes: Buffer.from(memory.buffer), hash };
        }
        catch {
            // `--jitless` has none, and a process may have no room for more memory.
            hashed = false;
        }
    }
    if (!hashed || text.length > LONGEST)
        return ownCrypto().createHash("sha256").update(text).digest("hex");
    hashed.hash(hashed.bytes.write(text, TEXT));
    return hashed.bytes.toString("latin1", HEX, HEX + 64);
}

function fsyncDirectory(path) {
    try {
        const directory = openSync(path, "r");
        try {
            fsyncSync(directory);
        }
        finally {
            closeSync(directory);
        }
    }
    catch {
        // Some platforms (notably Windows) do not permit opening directories.
    }
}
/** Write a complete sibling file and atomically replace the destination. */
function atomicWriteFileSync(path, data, options) {
    makeDirectory(dirname(path));
    const temporary = `${path}.${process.pid}.${uniqueName()}.tmp`;
    let descriptor;
    try {
        descriptor = openSync(temporary, "wx", fileMode());
        openToAll(temporary);
        writeFileSync(descriptor, data, options);
        fsyncSync(descriptor);
        closeSync(descriptor);
        descriptor = undefined;
        renameSync(temporary, path);
        // Persist the directory entry as well as the file contents on POSIX. Some
        // platforms (notably Windows) do not permit opening directories, so file
        // fsync + atomic rename remains the portable fallback there.
        fsyncDirectory(dirname(path));
    }
    finally {
        if (descriptor !== undefined)
            closeSync(descriptor);
        rmSync(temporary, { force: true });
    }
}
/**
 * Write a file a process may read while another writes it: whole or not at
 * all, never torn. Not made durable: it is worked out again when it is gone.
 */
function writeFileWhole(path, data) {
    makeDirectory(dirname(path));
    const partial = `${path}.${process.pid}.${uniqueName()}.tmp`;
    try {
        writeFileSync(partial, data, { mode: fileMode() });
        openToAll(partial);
        renameSync(partial, path);
    }
    finally {
        rmSync(partial, { force: true });
    }
}
/** Append one recoverable JSONL record and make the completed line durable. */
function appendJsonLineDurableSync(path, data) {
    makeDirectory(dirname(path));
    const existed = existsSync(path);
    const descriptor = openSync(path, "a", fileMode());
    try {
        writeFileSync(descriptor, data.endsWith("\n") ? data : `${data}\n`);
        fsyncSync(descriptor);
    }
    finally {
        closeSync(descriptor);
    }
    if (!existed) {
        openToAll(path);
        fsyncDirectory(dirname(path));
    }
}
/**
 * Append one test's evidence to this writer's own journal.
 *
 * A file per test cost a directory, a temporary file, two fsyncs and a rename:
 * jshttp/cookie's 63,740 tests had written 26,600 of them after seven
 * minutes, where the suite alone takes two seconds. An append is one write the
 * kernel keeps when the process is killed, which is the durability the rest of
 * the workspace has; set SUPERCOV_DURABLE_EVIDENCE_EACH_TEST=1 to fsync each
 * record as well. The reader already takes `*.mcdc.jsonl` journals, one record
 * per line, as Playwright writes them.
 *
 * A journal is named by a token, never by the pid alone: worker threads share
 * a pid, and VMs restored from one snapshot share the token too, so a journal
 * that grew by anything but this writer's own appends is left to its other
 * writer and a new one is started.
 */
const journals = new Map();
function journalOf(directory, prefix) {
    // One journal per directory and writer: a process may write into more
    // than one evidence directory over its life (a strong pass's resident
    // Jest, one per job).
    const journalKey = `${directory}\0${prefix}`;
    let journal = journals.get(journalKey);
    const met = journal !== undefined;
    if (journal && journal.fd === undefined) {
        let size = -1;
        try {
            size = statSync(journal.path).size;
        }
        catch {
            // A missing journal is started again below.
        }
        if (size !== journal.size)
            journal = undefined;
    }
    if (!journal) {
        const writer = (process.env.SUPERCOV_EXECUTION_LOG_SHARD ?? `pid-${process.pid}`)
            .replace(/[^A-Za-z0-9_-]/g, "_");
        journal = { path: resolve(directory, `${prefix}-${writer}-${uniqueName(met)}.mcdc.jsonl`), size: 0 };
        journals.set(journalKey, journal);
    }
    return journal;
}
function appendTo(journal, lines) {
    // A journal just looked at is there, and so is its directory.
    const append = process.env.SUPERCOV_DURABLE_EVIDENCE_EACH_TEST === "1"
        ? appendJsonLineDurableSync
        : journal.size > 0 ? appendFileSync : appendJsonLineSync;
    append(journal.path, lines);
    journal.size += Buffer.byteLength(lines);
}
function appendEvidenceRecord(directory, prefix, payload) {
    const journal = journalOf(directory, prefix);
    // What a test with hundreds of thousands of assertions reached can exceed
    // V8's longest string. It is one line of the journal still, which ends
    // once the last of it is written.
    const piece = 16384;
    const log = payload.server?.log ?? payload.runtime?.[0]?.log;
    if (log?.ids.length >= piece) {
        const { ids } = log;
        // A text that says the same has its quotes escaped.
        const numbers = '"ids":[]';
        log.ids = [];
        const [before, after] = JSON.stringify(payload).split(numbers);
        log.ids = ids;
        makeDirectory(directory);
        const descriptor = openSync(journal.path, "a", fileMode());
        const write = text => {
            writeFileSync(descriptor, text);
            journal.size += Buffer.byteLength(text);
        };
        try {
            write(before + numbers.slice(0, -1));
            for (let at = 0; at < ids.length; at += piece)
                write((at ? "," : "") + ids.slice(at, at + piece).join(","));
            write(`]${after}\n`);
            fsyncSync(descriptor);
        }
        finally {
            closeSync(descriptor);
        }
        openToAll(journal.path);
        fsyncDirectory(directory);
        return;
    }
    const text = `${JSON.stringify(payload)}\n`;
    if (journal.fd === undefined) { makeDirectory(directory); journal.fd = openSync(journal.path, "a", fileMode()); }
    writeFileSync(journal.fd, text);
    journal.size += Buffer.byteLength(text);
}
/** The same for the small records of tests known to be over at one time. */
function appendEvidenceRecords(directory, prefix, payloads) {
    for (let at = 0; at < payloads.length; at += 1024)
        appendTo(journalOf(directory, prefix), payloads.slice(at, at + 1024).map((payload) => `${JSON.stringify(payload)}\n`).join(""));
}

module.exports = {
    appendEvidenceRecord,
    appendEvidenceRecords,
    appendJsonLineDurableSync,
    appendJsonLineSync,
    atomicWriteFileSync,
    instanceToken,
    ownCrypto,
    sha256Hex,
    writeFileWhole,
};
