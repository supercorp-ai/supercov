// The Python runtime's end of life, and a fork in the middle of it. `close`
// runs from atexit, and a daemon thread can still be executing measured code
// after it: that is the setup that turned into a FileExistsError traceback in
// someone's test output (#35). A forked child inherits the parent's slots,
// which are shared pages, not copies.
import assert from "node:assert/strict";
import test from "node:test";
import { spawnSync } from "node:child_process";
import { resolve } from "node:path";

const runtimeDirectory = resolve(import.meta.dirname, "../../runtime/python");

function supportedPython() {
  const candidates = process.env.SUPERCOV_PYTHON
    ? [process.env.SUPERCOV_PYTHON]
    : ["python3.14", "python3.13", "python3.12", "python3.11", "python3.10", "python3.9", "python3", "python"];
  for (const candidate of candidates) {
    const probe = spawnSync(candidate, ["-c", "import sys; print(sys.version_info >= (3, 9))"], {
      encoding: "utf8",
    });
    if (probe.status === 0 && probe.stdout.trim() === "True") {
      return candidate;
    }
  }
  return null;
}

const python = supportedPython();
const skip = python ? false : "no CPython 3.9+ on PATH (or SUPERCOV_PYTHON)";

// One planned file with one statement, so a slot has a byte to write.
const SETUP = `
import json, os, sys, tempfile
sys.path.insert(0, sys.argv[1])
import supercov_runtime as rt
import supercov_probes

directory = tempfile.mkdtemp()
plan = os.path.join(directory, "plan.json")
statement = {"id": "s1", "start": [1, 0], "end": [1, 5], "lines": [1, 1], "exact": False}
file_plan = {key: [] for key in ("functions", "decisions", "loops", "logical", "matches", "tries")}
file_plan["statements"] = [statement]
with open(plan, "w") as stream:
    json.dump({"version": rt.PLAN_VERSION, "root": directory, "files": {"m.py": file_plan}}, stream)
evidence = os.path.join(directory, "evidence")
runtime = rt.Runtime(plan, evidence, "run", "main")
runtime.install()
HIT = supercov_probes.SLOT_HEADER
`;

// Drives the runtime exactly as an interpreter does -- install, record,
// close from atexit -- and then records once more, as a daemon thread still
// running measured code would. It reports what happened rather than
// asserting, so the test can say which property broke.
const CLOSE = `${SETUP}
runtime._record({"t": "probe"})
array = runtime.hits_var.get()
# Taken while the transport is open: close forgets the path along with the
# process that owned it, which is the very thing that made the reopen collide.
output_path = runtime.output_path
slot_path = array.path
runtime.close()

late = "accepted"
try:
    runtime._record({"t": "late"})
    array[HIT] = 1
except Exception as error:
    late = type(error).__name__

monitoring = getattr(sys, "monitoring", None)
detector = None
if monitoring is not None:
    detector = {
        "globalEvents": monitoring.get_events(runtime.tool_id) if runtime.tool_id is not None else 0,
        "stillRegistered": runtime.tool_id is not None
        and monitoring.register_callback(runtime.tool_id, monitoring.events.PY_START, None) is not None,
    }
with open(output_path, "rb") as stream:
    written = stream.read()
leftover = None
shared = None
if os.path.exists(slot_path):
    if slot_path.endswith(rt.SHARED_SLOT_SUFFIX):
        # macOS: the file names a shared memory object. Close removes the
        # object, so the reader finds nothing under the name to count.
        import _posixshmem
        with open(slot_path) as stream:
            name = stream.read().split()[0]
        try:
            os.close(_posixshmem.shm_open(name, os.O_RDONLY, 0))
            shared = "still there"
        except FileNotFoundError:
            shared = "removed"
        leftover = array[8:16].hex()
    else:
        with open(slot_path, "rb") as stream:
            leftover = stream.read(16)[8:16].hex()
print(json.dumps({
    "sharedSlot": shared,
    "late": late,
    "lateWritten": b'"t":"late"' in written,
    "exitMarker": b'"t":"exit"' in written,
    "detector": detector,
    "slotLeftover": leftover,
}))
`;

// A fork: the child must write into a slot of its own, and the parent's
// slot must not see what the child executed.
const FORK = `${SETUP}
runtime.switch({"test": "t", "phase": "call"})
parent = runtime.hits_var.get()
reader, writer = os.pipe()
pid = os.fork()
if pid == 0:
    child = runtime.hits_var.get()
    child[HIT] = 1
    os.write(writer, json.dumps({"separate": child.path != parent.path, "child": child[HIT]}).encode())
    os._exit(0)
os.waitpid(pid, 0)
report = json.loads(os.read(reader, 4096))
report["parentSawChild"] = parent[HIT] == 1
print(json.dumps(report))
`;

// Many phases, each starting a thread, with the cycle collector off: a
// finished thread must be freed by reference counting alone, and slots must
// be reused rather than piling up -- one per phase would mean a mapping per
// test, and on macOS unmapping a dirty one costs milliseconds.
const POOL = `${SETUP}
import gc, threading, weakref
gc.disable()
threads = []
for index in range(50):
    runtime.switch({"test": f"t{index}", "phase": "call"})
    thread = threading.Thread(target=lambda: runtime.hits_var.get().__setitem__(HIT, 1))
    thread.start()
    thread.join()
    threads.append(weakref.ref(thread))
    del thread
    runtime.switch(None)
print(json.dumps({
    "slots": runtime.next_slot,
    "threadsAlive": sum(1 for reference in threads if reference() is not None),
}))
`;

function run(script) {
  const result = spawnSync(python, ["-c", script, runtimeDirectory], { encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout.trim().split("\n").at(-1));
}

test("a record that arrives after close is turned away rather than crashing", { skip }, () => {
  // Close left the evidence file on disk and forgot the process owned it, so
  // the next record reopened the identical path -- same worker, same pid, a
  // token fixed for the collector's life -- and O_EXCL refused it.
  const outcome = run(CLOSE);
  assert.equal(outcome.late, "accepted", `a late record raised ${outcome.late}`);
  assert.equal(outcome.lateWritten, false, "and it is not written after the run's end");
});

test("close still writes the exit marker", { skip }, () => {
  // The marker is the transport's last record. Turning records away once
  // closed must not turn this one away too.
  assert.equal(run(CLOSE).exitMarker, true);
});

test("close marks its slots closed and leaves them in place, so a late write is never counted", { skip }, () => {
  // A daemon thread still holding its context's array writes into pages the
  // reader would otherwise read as that test's, so close zeroes the tag the
  // reader requires. It does not remove the file: a process that outlives the
  // test command closes while the reader is listing the evidence, and a slot
  // removed between the listing and the read failed the whole run.
  const { slotLeftover: leftover, sharedSlot } = run(CLOSE);
  assert.notEqual(leftover, null, "the slot file is still there");
  assert.match(leftover, /^0+$/, `slot tag left as ${leftover}`);
  // A shared memory slot (macOS) goes with its process's close: its name is
  // left, and the reader skips a name with nothing behind it.
  if (sharedSlot !== null) assert.equal(sharedSlot, "removed");
});

test("close stops the detector instead of observing and discarding", { skip }, () => {
  const { detector } = run(CLOSE);
  if (detector === null) return; // before 3.12 there is no detector to stop
  assert.equal(detector.globalEvents, 0, "no global event is left armed");
  assert.equal(detector.stillRegistered, false, "no callback is left registered");
});

test(
  "a forked child writes into a slot of its own",
  { skip: skip || (process.platform === "win32" ? "no fork on Windows" : false) },
  () => {
    const outcome = run(FORK);
    assert.equal(outcome.separate, true, "the child got its own slot");
    assert.equal(outcome.child, 1);
    assert.equal(outcome.parentSawChild, false, "the parent's slot does not see the child's hit");
  },
);

test("finished threads free their phase's slot, and slots are reused", { skip }, () => {
  const outcome = run(POOL);
  assert.equal(outcome.threadsAlive, 0, "a finished thread is freed without the cycle collector");
  assert.ok(outcome.slots <= 3, `${outcome.slots} slots for 50 phases`);
});


test("empty phases reserve identities without creating slots", { skip }, () => {
  const result = run(`${SETUP}
for index in range(100):
    runtime.switch({"test": f"empty{index}", "phase": "call"})
    runtime.assertion()
    runtime.switch(None)
runtime.close()
print(json.dumps({"slots": runtime.next_slot}))
`);
  assert.equal(result.slots, 0);
});

test("a context copied before its first hit is harvested before the assertion", { skip }, () => {
  const result = run(`${SETUP}
import contextvars
runtime.switch({"test": "copied", "phase": "call"})
copied = contextvars.copy_context()
copied.run(lambda: runtime.hits_var.get().__setitem__(HIT, 1))
# The original context still holds the shared reservation, not its mmap.
runtime.assertion()
with open(runtime.output_path, "rb") as stream:
    written = stream.read()
context = runtime.context.get()
print(json.dumps({"hit": written.find(b"\\2" + context.to_bytes(8, "little")), "assertion": written.find(b'"t":"assert"')}))
`);
  assert.ok(result.hit >= 0 && result.hit < result.assertion, JSON.stringify(result));
});

test("records spell strings as json.dumps does and read an inherited identity back", { skip }, () => {
  const result = run(`${SETUP}
import random
random.seed(7)
alphabet = ["a", "Z", " ", "~", '"', "\\\\", "\\n", "\\t", "\\x00", "\\x1f", "\\x7f", "é", "€", "\\U0001f600", "\\ud800", ":", ",", "{", "}", "-", "1"]
mismatches = []
for _ in range(5000):
    text = "".join(random.choice(alphabet) for _ in range(random.randint(0, 12)))
    if rt._json_string(text) != json.dumps(text):
        mismatches.append(text)
    identity = {"phase": "call", "retry": random.randint(0, 3), "test": text, "worker": "main"}
    if rt._json_load(rt._json_text(identity)) != identity:
        mismatches.append(identity)
print(json.dumps({"mismatches": len(mismatches)}))
`);
  assert.equal(result.mismatches, 0);
});

test("an unresolved reservation touched after close never opens evidence", { skip }, () => {
  const result = run(`${SETUP}
late = runtime.hits_var.get()
runtime.close()
late[HIT] = 1
print(json.dumps({"slots": runtime.next_slot, "output": runtime.output, "hit": late[HIT]}))
`);
  assert.deepEqual(result, { slots: 0, output: null, hit: 1 });
});

test("a fresh background context after fork cannot write the parent's slot", { skip: skip || process.platform === "win32" }, () => {
  const result = run(`${SETUP}
import contextvars
parent = runtime.hits_var.get()
parent[HIT] = 0
parent_path = parent.path
reader, writer = os.pipe()
pid = os.fork()
if pid == 0:
    def touch():
        child = runtime.hits_var.get()
        child[HIT] = 1
        return {"separate": child.path != parent_path}
    os.write(writer, json.dumps(contextvars.Context().run(touch)).encode())
    os._exit(0)
os.waitpid(pid, 0)
result = json.loads(os.read(reader, 4096))
result["parentSawChild"] = parent[HIT] == 1
print(json.dumps(result))
`);
  assert.deepEqual(result, { separate: true, parentSawChild: false });
});

test("positioned transport writes preserve mmap framing through growth and overflow", { skip: skip || process.platform === "win32" }, () => {
  const outcome = run(`${SETUP}
# Force both backends on the same platform and compare every frame byte.
# Small capacities exercise remapping/resizing and the dropped-record header.
rt.TRANSPORT_INITIAL_CAPACITY = 256
rt.TRANSPORT_MAX_CAPACITY = 2048
rt.TRANSPORT_MAX_RECORD_SIZE = 512
outputs = []
for backend in [lambda fd, size: rt.mmap.mmap(fd, size), lambda fd, size: rt._FileOutput(fd)]:
    rt._open_transport = backend
    target = rt.Runtime(plan, evidence, "run", "transport")
    target._open_output()
    start = target.output_cursor
    for i in range(40):
        target._write_payload(json.dumps({"t": "probe", "i": i, "data": "x" * 60}).encode())
    path = target.output_path
    capacity, dropped, cursor = target.output_capacity, target.dropped_records, target.output_cursor
    target._close_output()
    with open(path, "rb") as stream: data = stream.read()
    outputs.append((data[start:], data[16:32], capacity, dropped, cursor))
print(json.dumps({"equal": outputs[0] == outputs[1], "grown": outputs[0][2], "dropped": outputs[0][3]}))
`);
  assert.equal(outcome.equal, true);
  assert.equal(outcome.grown, 2048);
  assert.ok(outcome.dropped > 0);
});

test("positioned transport retries short writes and commits only a complete frame", { skip: skip || process.platform === "win32" }, () => {
  const outcome = run(`${SETUP}
import struct, zlib
runtime.output.close()
runtime.output = rt._FileOutput(runtime.output_descriptor)
original = rt.os.pwrite
writes = []
def short_write(fd, data, offset):
    written = original(fd, data[:7], offset)
    writes.append((offset, written))
    return written
rt.os.pwrite = short_write
start = runtime.output_cursor
payload = b'{"t":"probe","value":"more than seven bytes"}'
runtime._write_payload(payload)
rt.os.pwrite = original
with open(runtime.output_path, "rb") as stream:
    stream.seek(start); data = stream.read(runtime.output_cursor - start)
length, checksum = struct.unpack_from("<II", data, 4)
print(json.dumps({"commitLast": writes[-1] == (start, 1), "writes": len(writes),
                  "committed": data[0], "payload": data[16:16+length] == payload,
                  "checksum": checksum == zlib.crc32(payload)}))
`);
  assert.equal(outcome.commitLast, true);
  assert.ok(outcome.writes > 3);
  assert.equal(outcome.committed, 1);
  assert.equal(outcome.payload, true);
  assert.equal(outcome.checksum, true);
});

test("failed positioned writes leave a frame uncommitted and preserve earlier records", { skip: skip || process.platform === "win32" }, () => {
  const outcome = run(`${SETUP}
runtime.output.close()
runtime.output = rt._FileOutput(runtime.output_descriptor)
start = runtime.output_cursor
with open(runtime.output_path, "rb") as stream: prefix = stream.read(start)
original = rt.os.pwrite
calls = 0
def stalled_write(fd, data, offset):
    global calls
    calls += 1
    return original(fd, data[:7], offset) if calls == 1 else 0
rt.os.pwrite = stalled_write
failed = False
try:
    runtime._write_payload(b'{"t":"probe","value":"interrupted"}')
except OSError:
    failed = True
finally:
    rt.os.pwrite = original
with open(runtime.output_path, "rb") as stream: data = stream.read()
print(json.dumps({"failed": failed, "committed": data[start], "prefix": data[:start] == prefix,
                  "cursor": runtime.output_cursor == start}))
`);
  assert.equal(outcome.failed, true);
  assert.equal(outcome.committed, 0);
  assert.equal(outcome.prefix, true);
  assert.equal(outcome.cursor, true);
});

test("busy file transports switch to mmap without changing existing evidence", { skip: skip || process.platform === "win32" }, () => {
  const outcome = run(`${SETUP}
runtime.output.close()
runtime.output = rt._FileOutput(runtime.output_descriptor)
start = runtime.output_cursor
with open(runtime.output_path, "rb") as stream: prefix = stream.read(start)
rt.TRANSPORT_MAP_AFTER_BYTES = start + 64
runtime._write_payload(b'{"t":"probe","value":"switch after the previous records were written"}')
mapped = isinstance(runtime.output, rt.mmap.mmap)
# A later resize must keep the busy transport mapped.
runtime._grow_output(runtime.output_capacity + 1)
still_mapped = isinstance(runtime.output, rt.mmap.mmap)
with open(runtime.output_path, "rb") as stream: data = stream.read()
# Capacity is the one header field growth deliberately changes.
print(json.dumps({"mapped": mapped, "stillMapped": still_mapped,
                  "prefix": data[:16] == prefix[:16] and data[24:start] == prefix[24:],
                  "committed": data[start]}))
`);
  assert.equal(outcome.mapped, true);
  assert.equal(outcome.stillMapped, true);
  assert.equal(outcome.prefix, true);
  assert.equal(outcome.committed, 1);
});

test("a failed optional mmap upgrade keeps recording through positioned writes", { skip: skip || process.platform === "win32" }, () => {
  const outcome = run(`${SETUP}
runtime.output.close()
runtime.output = rt._FileOutput(runtime.output_descriptor)
start = runtime.output_cursor
rt.TRANSPORT_MAP_AFTER_BYTES = start
original = rt.mmap.mmap
calls = 0
def unavailable(*args, **kwargs):
    global calls
    calls += 1
    raise OSError("no mapping available")
rt.mmap.mmap = unavailable
try:
    runtime._write_payload(b'{"t":"probe","value":1}')
    second = runtime.output_cursor
    runtime._write_payload(b'{"t":"probe","value":2}')
finally:
    rt.mmap.mmap = original
with open(runtime.output_path, "rb") as stream: data = stream.read()
print(json.dumps({"calls": calls, "first": data[start], "second": data[second]}))
`);
  assert.equal(outcome.calls, 1);
  assert.equal(outcome.first, 1);
  assert.equal(outcome.second, 1);
});

test("a condition kept in a local marks the bytes its calls would, however it is left", { skip }, () => {
  const outcome = run(`
import ast, itertools, json, os, sys, tempfile
sys.path.insert(0, sys.argv[1])
import supercov_runtime as rt

directory = tempfile.mkdtemp()
body = '''
def NAME(a, b, c, on):
    said = []
    if a and (b or not c):
        said.append(1)
    elif not (a or b) and c:
        said.append(2)
    while (a or b) and not c:
        if b and on.stop(b):
            break
        a, b, c = b, c, a
        if len(said) > 3 or on.fail(a):
            raise KeyError(len(said))
        said.append(3)
    else:
        said.append(4)
    def inner(d):
        if d and a or b:
            yield 5
        said.append(6)
        if c or d and b:
            yield 7
    said += zip(inner(a), inner(not a))
    class Held:
        if a and b:
            kept = 8
        else:
            kept = 9
    return said + [Held.kept] LOOKS
'''
# The one that names locals calls a probe for each condition.
source = body.replace("NAME", "kept").replace("LOOKS", "") + body.replace("NAME", "called").replace("LOOKS", "or locals")
decisions = []
def span(node):
    return [[node.lineno, node.col_offset], [node.end_lineno, node.end_col_offset]]
def leaves(node, nots=0):
    if isinstance(node, ast.BoolOp):
        return [leaf for value in node.values for leaf in leaves(value, nots)]
    if isinstance(node, ast.UnaryOp):
        return leaves(node.operand, nots + 1)
    return [{"span": span(node), "not": nots}]
tests = [node.test for node in ast.walk(ast.parse(source)) if isinstance(node, (ast.If, ast.While))]
for number, tested in enumerate(sorted(tests, key=lambda node: node.lineno)):
    decisions.append({"id": "d%d" % number, "span": span(tested), "conditions": leaves(tested), "outcomeTrue": "t%d" % number, "outcomeFalse": "f%d" % number})
file_plan = {key: [] for key in ("statements", "functions", "loops", "logical", "matches", "tries")}
file_plan["decisions"] = decisions
plan = os.path.join(directory, "plan.json")
with open(plan, "w") as stream:
    json.dump({"version": rt.PLAN_VERSION, "root": directory, "files": {"m.py": file_plan}}, stream)
with open(os.path.join(directory, "m.py"), "w") as stream:
    stream.write(source)
runtime = rt.Runtime(plan, os.path.join(directory, "evidence"), "run", "main")
runtime.install()
sys.path.insert(0, directory)
import m
class On:
    def __init__(self, stop, fail): self.stops, self.fails = stop, fail
    def stop(self, value): return self.stops
    def fail(self, value):
        if self.fails == 2: raise ValueError(value)
        return self.fails
regions = [start for start, width, d in runtime.index.region_table] + [runtime.slot_bytes]
half = len(decisions) // 2
different, marked = [], 0
for number, (a, b, c, stop, fail) in enumerate(itertools.product((0, 1), (0, 1), (0, 1), (0, 1), (0, 1, 2))):
    said, marks = [], []
    for name in ("kept", "called"):
        runtime.switch({"test": "%s-%d" % (name, number), "phase": "call"})
        try: said.append(repr(getattr(m, name)(a, b, c, On(stop, fail))))
        except Exception as error: said.append(repr(error))
        slot = runtime.hits_var.get()
        marks.append(bytes(slot[regions[0]:] if hasattr(slot, "find") else b""))
    # The second function's regions follow the first's, in the same order.
    size = regions[half] - regions[0]
    if said[0] != said[1] or marks[0][:size] != marks[1][size:] or any(marks[0][size:]) or any(marks[1][:size]):
        different.append((number, said))
    marked += sum(marks[0])
kept = [name for name in m.kept.__code__.co_varnames if name.startswith("_scv")]
print(json.dumps({"different": different, "marked": marked, "kept": len(kept), "called": [name for name in m.called.__code__.co_varnames if name.startswith("_scv")]}))
`);
  assert.deepEqual(outcome.different, []);
  assert.ok(outcome.marked > 100, JSON.stringify(outcome));
  assert.ok(outcome.kept > 0, JSON.stringify(outcome));
  assert.deepEqual(outcome.called, []);
});

test("a slot something still holds keeps its marks, and is recorded again once free where it has more", { skip }, () => {
  const twoStatements = SETUP.replace("= [statement]", '= [statement, {**statement, "id": "s2", "start": [2, 0], "end": [2, 5], "lines": [2, 2]}]');
  // A small slot is recorded whole, a larger one by its blocks.
  for (const [whole, plain, compressed] of [["rt.HARVEST_WHOLE_BYTES", 2, 3], ["0", 1, 0]]) {
  const outcome = run(`${twoStatements}
import contextvars, zlib
rt.HARVEST_WHOLE_BYTES = ${whole}
forms = []
def harvests():
    forms.clear()
    with open(runtime.output_path, "rb") as stream: data = stream.read()
    cursor, found = rt.TRANSPORT_HEADER_SIZE, []
    while data[cursor] == 1:
        length = int.from_bytes(data[cursor + 4 : cursor + 8], "little")
        payload = data[cursor + rt.TRANSPORT_RECORD_HEADER_SIZE :][:length]
        if payload[:1] in (b"\\0", b"\\1", b"\\2", b"\\3"):
            blocks = payload[9:] if payload[:1] in (b"\\1", b"\\2") else zlib.decompress(payload[9:])
            forms.append(payload[0])
            found.append([int.from_bytes(payload[1:9], "little"), int.from_bytes(blocks[:4], "little"), sum(blocks[4:])])
        cursor = (cursor + rt.TRANSPORT_RECORD_HEADER_SIZE + length + 7) & ~7
    return found
context = runtime.switch({"test": "held", "phase": "call"})
runtime.hits_var.get()[HIT] = 1
slot = runtime.hits_var.get()
if hasattr(slot, "resolved"): slot = slot.resolved
runtime.assertion()
held = [slot[HIT]]
runtime.switch({"test": "next", "phase": "call"})
held.append(slot[HIT])
before = harvests()
slot[HIT + 1] = 1
del slot
runtime.switch(None)
after = harvests()
cleared = [free[HIT] for free in runtime.free_slots]
# One that is given to another phase has nothing recorded of that.
same = runtime.switch({"test": "same", "phase": "call"})
runtime.hits_var.get()[HIT] = 1
# A process that has written much compresses the rest.
rt.HARVEST_PLAIN_BYTES = 0
runtime.assertion()
runtime.switch(None)
print(json.dumps({"context": context, "same": same, "hit": HIT, "held": held, "before": before, "after": after, "again": harvests()[len(after):], "free": cleared, "forms": forms}))
`);
  const harvest = [outcome.context, outcome.hit, 1];
  assert.deepEqual(outcome.held, [1, 1]);
  assert.deepEqual(outcome.before, [harvest]);
  assert.deepEqual(outcome.after, [harvest, [outcome.context, outcome.hit, 2]]);
  assert.deepEqual(outcome.again, [[outcome.same, outcome.hit, 1]]);
  assert.deepEqual(outcome.free, [0]);
  assert.deepEqual(outcome.forms, [plain, plain, compressed]);
  }
});
