"""Supercov's stdlib-only Python runtime.

Rust decides the denominator ahead of the run and ships it as a plan: every
statement, function, decision, loop, match and exception-flow obligation
with a stable id and a source span. `supercov_probes` compiles a probe for
each into the measured modules as they are imported; this module owns what
the probes write into, and turns it into evidence per test phase. It never
changes a file on disk, never computes a coverage verdict, and imports
nothing outside the standard library.

Where a probe writes. Every context -- a test phase, or the background -- is
handed a slot: a small file mapped into memory, one byte per obligation and
a region per decision. A probe is a byte store into the current context's
slot. The kernel owns those pages, so what a process observed outlives the
process however it ends -- `os._exit`, SIGTERM, SIGKILL -- and the reader
collects whatever no harvest reached. A harvest records a slot's set bytes on
the evidence transport; it runs at a test's first assertion, once no thread
or task holds the slot any more -- when its phase ends, usually -- and at
exit. The slot is then cleared for the next context: a mapping is never
unmapped while the process measures, because unmapping dirty shared pages
flushes them synchronously (3 ms on macOS, per phase).

Supported interpreters: CPython 3.9 and newer.
"""

from __future__ import annotations

import atexit
import builtins
import contextvars
import _thread
import itertools
import mmap
import os
import sys
import time
import zlib
import operator as _operator
import math as _math


def _own(module):
    """`module` as it is now, in a module of Supercov's."""
    own = type(module)(module.__name__)
    own.__dict__.update(module.__dict__)
    return own


# A test puts a stand-in for what the code it tests calls -- `os.getpid`,
# `time.time`, `open` -- or takes it away, and its phase ends with that still
# in place. This module calls each as it was when the interpreter started: its
# functions find their built-in ones by `__builtins__` here.
__builtins__ = dict(vars(builtins))
os, mmap, time, zlib = map(_own, (os, mmap, time, zlib))
os.path = _own(os.path)
_getrefcount = sys.getrefcount

PLAN_VERSION = 1
EVIDENCE_VERSION = 1
CONTEXT_ENV = "SUPERCOV_CONTEXT"
PLAN_ENV = "SUPERCOV_PYTHON_PLAN"
EVIDENCE_DIR_ENV = "SUPERCOV_PYTHON_EVIDENCE_DIR"
RUN_ID_ENV = "SUPERCOV_RUN_ID"
SOURCE_ROOT_ENV = "SUPERCOV_PYTHON_SOURCE_ROOT"
# Set by Supercov's `docker` launcher in a service built from the copy.
CONTAINER_ENV = "SUPERCOV_CONTAINER"
WORKER_ENV = "SUPERCOV_PYTHON_WORKER"
TIMING = bool(os.environ.get("SUPERCOV_PYTHON_TIMING"))
# Debug only: leave out one piece of the runtime to measure what it costs --
# `harvest` skips turning slots into records, `detector` the unprobed-module
# detector.
STUB = os.environ.get("SUPERCOV_PYTHON_STUB", "")
_timing = {"switch": [0, 0.0], "harvest": [0, 0.0]}

TRANSPORT_MAGIC = b"SCVPYTH1"
TRANSPORT_VERSION = 2
TRANSPORT_HEADER_SIZE = 64
TRANSPORT_RECORD_HEADER_SIZE = 16
TRANSPORT_INITIAL_CAPACITY = 1024 * 1024
TRANSPORT_MAP_AFTER_BYTES = 64 * 1024
TRANSPORT_MAX_CAPACITY = 512 * 1024 * 1024
TRANSPORT_MAX_RECORD_SIZE = 4 * 1024 * 1024
# The slot layout every process of a run shares, written once beside the
# evidence. A slot file names the layout in its header; a zeroed name marks
# a slot its process closed, whose bytes the reader must not count.
LAYOUT_NAME = "layout.json"
SLOT_SUFFIX = ".slot"
# On macOS a slot is a POSIX shared memory object, named in a small file with
# this suffix beside the transport. CPython's mmap asks macOS for F_FULLFSYNC
# on the file it maps, which flushes the drive's cache: 3.7 ms per slot, which
# was the largest single cost of starting a measured interpreter. A shared
# memory object has no drive behind it and is mapped in microseconds, and the
# kernel keeps it, like the file's pages, whatever happens to the process.
SHARED_SLOT_SUFFIX = ".shm"
# Imported with the first slot: an interpreter that never runs measured code
# never maps one.
_posixshmem = None if sys.platform == "darwin" else False
# A harvest records a slot by blocks of this many bytes, up to a chunk of
# places and blocks to a record: under the transport's bound uncompressed.
HARVEST_BLOCK = 1024
HARVEST_CHUNK = 4096
# A process's hits are written as they are until it has written this much:
# compressing those of one test takes five times as long as all else that is
# done to record them. The rest are compressed.
HARVEST_PLAIN_BYTES = 32 * 1024 * 1024
# What follows a slot this small's first set byte is recorded whole: one copy
# is less work than finding the blocks that have some and copying each.
HARVEST_WHOLE_BYTES = 16 * 1024
# What aligns a transport's next frame, by how many bytes that takes.
_PADDING = tuple(bytes(count) for count in range(8))

_monitoring = getattr(sys, "monitoring", None)  # 3.12+: only the unprobed-module detector uses it


def _now_ms() -> int:
    return int(time.time() * 1000)


# Records are JSON, written without the `json` package: importing it costs a
# child interpreter milliseconds (it pulls in `re`), and a suite that launches
# thousands of interpreters pays that per process. Most strings a record holds
# are printable ASCII without a quote or backslash, whose JSON is themselves
# in quotes; anything else goes through `_json`, json's C half, loaded then.
_JSON_ESCAPES = {'"': '\\"', "\\": "\\\\", "\n": "\\n", "\r": "\\r", "\t": "\\t", "\b": "\\b", "\f": "\\f"}


def _json_string(text: str) -> str:
    """`text` as `json.dumps` spells it, ASCII only."""
    if text.isascii() and text.isprintable() and '"' not in text and "\\" not in text:
        return '"' + text + '"'
    # Rarer strings -- an argv holding a newline, say -- a character at a
    # time: importing `_json` for them cost an interpreter a quarter of a
    # millisecond, which a suite launching thousands pays thousands of times.
    out = ['"']
    for character in text:
        escaped = _JSON_ESCAPES.get(character)
        if escaped is not None:
            out.append(escaped)
        elif " " <= character <= "~":
            out.append(character)
        else:
            code = ord(character)
            if code > 0xFFFF:
                code -= 0x10000
                out.append("\\u%04x\\u%04x" % (0xD800 | (code >> 10), 0xDC00 | (code & 0x3FF)))
            else:
                out.append("\\u%04x" % code)
    out.append('"')
    return "".join(out)


def _json_text(value) -> str:
    """`value` as compact ASCII JSON: the str, int, bool, None, list and dict
    shapes a record is made of."""
    kind = type(value)
    if kind is str:
        return _json_string(value)
    if kind is int:
        return str(value)
    if kind is bool:
        return "true" if value else "false"
    if value is None:
        return "null"
    if kind is dict:
        return "{" + ",".join(_json_string(str(key)) + ":" + _json_text(item) for key, item in value.items()) + "}"
    if kind is list or kind is tuple:
        return "[" + ",".join(map(_json_text, value)) + "]"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, str):
        return _json_string(str(value))
    if isinstance(value, int):
        return str(int(value))
    raise TypeError(f"a Supercov record cannot hold {kind.__name__}")


class _ParseContext:
    strict = True
    object_hook = None
    object_pairs_hook = None
    parse_float = float
    parse_int = int

    @staticmethod
    def parse_constant(name):
        raise ValueError(f"not JSON: {name}")


def _flat_object(text: str):
    """A flat JSON object of plain strings and integers -- what
    `child_environment` writes for an identity -- or None for anything else,
    which `_json_load` hands to the JSON scanner."""
    if "\\" in text or not text.startswith("{") or not text.endswith("}"):
        return None
    result: dict = {}
    if text == "{}":
        return result
    index, end = 1, len(text)
    while True:
        if text[index : index + 1] != '"':
            return None
        close = text.find('"', index + 1)
        if close < 0:
            return None
        key, index = text[index + 1 : close], close + 1
        if text[index : index + 1] != ":":
            return None
        index += 1
        if text[index : index + 1] == '"':
            close = text.find('"', index + 1)
            if close < 0:
                return None
            value, index = text[index + 1 : close], close + 1
        else:
            start = index
            if text[index : index + 1] == "-":
                index += 1
            while index < end and "0" <= text[index] <= "9":
                index += 1
            if index == start or text[start:index] == "-":
                return None
            value = int(text[start:index])
        result[key] = value
        separator = text[index : index + 1]
        index += 1
        if separator == "}" and index == end:
            return result
        if separator != ",":
            return None


def _json_load(text: str):
    """Parse JSON with `_json`'s C scanner, which is all `json.loads` is,
    unless it is the flat object an identity is written as."""
    flat = _flat_object(text)
    if flat is not None:
        return flat
    try:
        from _json import make_scanner
    except ImportError:  # pragma: no cover
        import json

        return json.loads(text)
    try:
        value, end = make_scanner(_ParseContext())(text, 0)
    except StopIteration:
        raise ValueError("not JSON") from None
    if end != len(text):
        raise ValueError("trailing data after JSON")
    return value


def _digits(mask: int, width: int) -> str:
    """A base-3 evaluation mask as the vector digits the evidence carries:
    per condition 0 not evaluated, 1 false, 2 true."""
    out = []
    for _ in range(width):
        out.append("012"[mask % 3])
        mask //= 3
    return "".join(out)


class _Decision:
    """What a decision's vectors imply, beyond themselves."""

    __slots__ = ("id", "width", "outcome_true", "outcome_false", "logical")

    def __init__(self, plan: dict, logical: list) -> None:
        self.id = plan["id"]
        self.width = len(plan["conditions"])
        self.outcome_true = plan["outcomeTrue"]
        self.outcome_false = plan["outcomeFalse"]
        self.logical = logical

    def implied(self, digits: str, outcome: bool, into: list) -> None:
        """The outcome hit, and each logical operator's: evaluated when a leaf
        of its right operand was, short-circuited when only earlier ones were."""
        into.append(self.outcome_true if outcome else self.outcome_false)
        for logical in self.logical:
            if any(digits[index] != "0" for index in logical["operandLeaves"]):
                into.append(logical["evaluated"])
            elif any(digits[index] != "0" for index in logical["previousLeaves"]):
                into.append(logical["shortCircuit"])


class _FileOutput:
    """Write transport frames directly on macOS, without a second mapping.

    The hot hit slots still use shared mmap pages. Transport records are
    already batched and serialized under the runtime lock, so positioned
    writes retain the same payload-before-commit protocol. This avoids
    CPython's macOS-only F_FULLFSYNC on every mmap creation/remapping; it
    does not buffer evidence in Python or change the on-disk format.
    Busy processes switch to mmap after 64 KiB to amortize its setup cost
    instead of paying for positioned writes for every subsequent frame.
    The Runtime owns the descriptor, including across fork and close.
    """

    def __init__(self, descriptor):
        self.descriptor = descriptor
        self.map_failed = False

    def write_at(self, offset, data):
        while data:
            written = os.pwrite(self.descriptor, data, offset)
            if written <= 0:
                raise OSError("Python evidence transport write made no progress")
            offset += written
            data = data[written:]

    def flush(self):
        # Positioned writes are in the kernel's page cache once `pwrite`
        # returns, which is all a killed process needs; a slot's shared pages
        # are never synced either. An fsync bought durability across a
        # machine crash that nothing after one could use, at a cost to every
        # interpreter.
        pass

    def close(self):
        pass


def _open_transport(descriptor, capacity):
    if sys.platform == "darwin":
        return _FileOutput(descriptor)
    return mmap.mmap(descriptor, capacity, access=mmap.ACCESS_WRITE)


def _transport_write(output, offset, data):
    if isinstance(output, _FileOutput):
        output.write_at(offset, data)
    else:
        output[offset:offset + len(data)] = data


# Values a mutant's value probe works the mutant's value out for: built-in
# types whose operators and methods run none of the program's code.
_ORDERED_NUMBERS = frozenset((int, float, bool))
_NUMBERS = frozenset((int, float, bool, complex))
_PLAIN = frozenset((int, float, bool, complex, str, bytes, tuple, list, type(None), frozenset, set))
_TRUTHY = frozenset((bool, int, float, complex, str, bytes, tuple, list, dict, set, frozenset, type(None)))


def _set_guard(guards: list | None, index: int) -> None:
    """Sets the instrumented code's guard `index` (`supercov_instrument.
    _DecidedNone`): its site is no longer probed where it is."""
    if guards is not None:
        guards[index] = True


class _ValueState:
    """What a context's value probes have seen: each site's outcomes, and
    the outcomes not yet written."""

    __slots__ = ("context", "seen", "buffer", "pending")

    def __init__(self, context: int) -> None:
        self.context = context
        self.seen: dict[str, set] = {}
        self.buffer: list = []
        self.pending = False


# Outcomes that show a mutant infects, or that the probe could not tell:
# written at once, so a process killed during its test keeps them. The
# others are written at the context's end; one that is lost reads as never
# evaluated, which keeps no test from a mutant it could infect.
_DECISIVE = frozenset(("eq", "differs", "other"))
_BATCH = 400


def _same(a, b) -> bool:
    """Whether two results cannot be told apart: the same type and value,
    a float's sign of zero included. NaN is never the same."""
    kind = type(a)
    if kind is not type(b):
        return False
    if kind is float:
        return a == b and _math.copysign(1.0, a) == _math.copysign(1.0, b)
    if kind is complex:
        return _same(a.real, b.real) and _same(a.imag, b.imag)
    if kind in (int, bool, str, bytes, type(None)):
        return a == b
    if kind is tuple:
        return len(a) == len(b) and all(_same(x, y) for x, y in zip(a, b))
    return False


class _Iteration:
    """Let the comprehension drive the original iterator. Python can call
    iter more than once, and a generator may never ask for an item."""

    __slots__ = ("source", "hits", "entered", "zero")

    def __init__(self, source, hits, entered, zero):
        self.source = source
        self.hits = hits
        self.entered = entered
        self.zero = zero

    def __iter__(self):
        self.source = iter(self.source)
        return self

    def __next__(self):
        if self.hits is None:
            return next(self.source)
        try:
            item = next(self.source)
        except StopIteration:
            self.hits.get()[self.zero] = 1
            self.hits = None
            raise
        self.hits.get()[self.entered] = 1
        self.hits = None
        return item


class _Tested:
    """Pass the first truth read on to Python. Some versions test the
    same object again in nested expressions, so only reuse it once."""

    __slots__ = ("value", "truth")

    def __init__(self, value, truth):
        self.value = value
        self.truth = truth

    def __bool__(self):
        truth = self.truth
        if truth is None:
            return not not self.value
        self.truth = None
        return truth


class _Operand:
    """What a standalone BoolOp's right operand gave."""

    __slots__ = ("value",)

    def __init__(self, value):
        self.value = value


class _Hits(mmap.mmap):
    """A slot: one small file mapped for the probes, handed to one context
    at a time.

    A subclass so it can carry its context, the evaluations in progress of
    its multi-condition decisions, what was last recorded of it for that
    context, and the file it maps.
    """

    # What a function takes of its context's slot as it begins: its byte
    # markers, the reference used to find held frames, and the
    # slot itself.
    __slots__ = ("context", "states", "recorded", "path", "descriptor", "shared", "seen")


class _LazyHits:
    """Reserve a phase's identity without mapping an empty evidence file.

    The first probe resolves the reservation and replaces it in its current
    ContextVar, so subsequent probes still write straight into the mmap.
    Contexts copied before that first probe share the reservation, including
    the resolved slot, and keep it alive until their work finishes.
    """

    __slots__ = ("runtime", "context", "resolved")

    def __init__(self, runtime, context):
        self.runtime, self.context, self.resolved = runtime, context, None

    def _get(self):
        if self.resolved is None:
            with self.runtime.lock:
                if self.resolved is None:
                    self.resolved = self.runtime._allocate_hits(self.context)
        if self.runtime.hits_var.get() is self:
            self.runtime.hits_var.set(self.resolved)
        return self.resolved

    def __getitem__(self, key):
        return self._get()[key]

    def __setitem__(self, key, value):
        self._get()[key] = value

    def __getattr__(self, name):
        return getattr(self._get(), name)


class _Never:
    """The list of a sink, whose mark is `None`: nothing is to be stored."""

    def __getitem__(self, index):
        return None


class _Current:
    """The slot of a function that goes on in another context than it began
    in: what it stores is for the slot of the context it is in then."""

    def __init__(self, get) -> None:
        self.get = get

    def __setitem__(self, index, value):
        self.get()[index] = value


class _Always:
    """The list of a function that goes on in another context than it began
    in: everything is still to be stored."""

    def __getitem__(self, index):
        return self

    def __setitem__(self, index, value):
        pass


class _Sink(bytearray):
    """Where probes write once the runtime has closed, or when no slot could
    be mapped: nothing it holds is recorded."""

    __slots__ = ("context", "states")

    @property
    def seen(self):
        return _Never(), None, self



class _DecisionState:
    """One multi-condition decision's evaluation in one context.

    `mask` holds a base-3 digit per condition for the evaluation in progress.
    A nested evaluation of the same decision -- a recursive call inside a
    condition -- saves the outer one and restores it when the inner closes.
    """

    __slots__ = ("mask", "last", "saved")

    def __init__(self) -> None:
        self.mask = 0
        self.last = -1
        self.saved: list = []


class Runtime:
    def __init__(self, plan_path: str, evidence_dir: str, run_id: str, worker: str) -> None:
        import supercov_probes

        root, index = supercov_probes.load_plan(plan_path, PLAN_VERSION)
        self.root = os.path.realpath(root)
        # A server a browser suite starts runs in Supercov's copy of the
        # project, `root`, and may still import the project from where it
        # is: an editable install puts the checkout on `sys.path`.
        source_root = os.environ.get(SOURCE_ROOT_ENV)
        self.roots = (self.root,) + ((os.path.realpath(source_root),) if source_root else ())
        self.evidence_dir = evidence_dir
        self.run_id = run_id
        self.worker = worker
        self.tool_id = None
        self.lock = _thread.RLock()
        self.path_cache: dict[str, str | None] = {}
        self.real_directories: dict[str, str] = {}
        self.under_root = False
        self.context = contextvars.ContextVar("supercov_python_context", default=0)
        # The value probe sites whose mutants this context has already
        # infected: no later evaluation there changes a verdict, so their
        # probes only run the program's own operation.
        self.background_values = _ValueState(0)
        self.values = contextvars.ContextVar("supercov_python_values", default=self.background_values)
        self.pending_values: list = []
        # The probe sites some test's mutant infected, in this process
        # (`_infected`): their probes only run the program's operation from
        # then on, and the instrumented code skips a `None` or arithmetic
        # site's call altogether.
        self.decided: set[str] = set()
        self.identities: dict[int, dict] = {}
        # The phase a test started this process in, through SUPERCOV_CONTEXT.
        self.inherited_identity = None
        self.next_context = 1
        self.asserted: set[int] = set()
        # (context, file, line) of every site probe already handled.
        self.probed_sites: set[tuple[int, str, int]] = set()
        self.seen_hits: set = set()
        # (context, site, outcome) a mutant's value probe recorded.
        self.seen_vectors: set = set()
        self._id_json: dict = {}
        # What the records of one attempt's phases share, spelled once for the
        # last attempt seen: whose it is, and the text.
        self._phase_shared: tuple = (None, b"")
        self._outcome_shared: tuple = (None, b"", b"")
        self.pytest_active = False
        self.reported_limitations: set = set()
        self.output_path = None
        self.output_descriptor = None
        self.output = None
        self.output_capacity = 0
        self.output_cursor = TRANSPORT_HEADER_SIZE
        self.output_pid = None
        self.output_token = f"{time.time_ns():x}-{id(self) & 0xFFFF:x}"
        # Tells this interpreter's shared memory slots from those of an
        # earlier process that had the same pid.
        self.shared_token = f"{time.time_ns() & 0xFFFFFF:x}"
        self.dropped_records = 0
        self.closed = False
        self.registered_events: tuple = ()
        # The plan, numbered into the slot layout; see supercov_probes.
        self.index = index
        self.probe_files = index.files
        self.probe_sites = index.sites
        # In an image built from the copy, the copy's files are at a path of
        # the image's own (`/app`). Each planned file by its name, to find that
        # path from the first file imported from it.
        self.container_candidates: dict[str, list[str]] | None = None
        if os.environ.get(CONTAINER_ENV) == "1":
            self.container_candidates = {}
            for relative in list(index.files) + list(index.sites):
                self.container_candidates.setdefault(relative.rsplit("/", 1)[-1], []).append(relative)
        self.container_tried: set[tuple[str, str]] = set()
        self.container_map: tuple[str, str] | None = None
        self.probe_ids = index.ids
        self.probe_decisions = index.decisions
        self.loaded_decisions: dict[int, _Decision] = {}
        self.regions = index.regions
        self.slot_header = supercov_probes.SLOT_HEADER
        self.slot_bytes = index.slot_bytes
        # What a harvest stores over what it copied of a free slot.
        self.slot_zeros = memoryview(bytes(HARVEST_BLOCK if self.slot_bytes > HARVEST_WHOLE_BYTES else self.slot_bytes))
        self.slot_tag = bytes.fromhex(index.digest[:16])
        self.pow3 = [3**i for i in range(index.max_width + 1)]
        self.live_slots: list = []
        self.free_slots: list = []
        self.next_slot = 0
        # How many references `_holders` sees to an object only the slot
        # list holds: taken through the same code, so it is right whatever
        # the interpreter counts along the way.
        # A slot holds itself once more, in `seen`.
        self.free_refs = self._holders([object()], 0) + 1
        # A reference from each held frame lets a phase switch find it.
        self.last = object()
        # Keep room for background and current work. Other concurrent
        # contexts can write straight through when the lists are full.
        self.mark_limit = max(2, 262144 // self.slot_bytes)
        self.last_refs = _getrefcount(self.last)
        # The locals to replace in a function that goes on in another context,
        # by its code: most have none.
        self.held_names: dict = {}
        self.probing = None
        # Created at install, when the background's slot can be.
        self.hits_var = None

    # -- evidence transport -------------------------------------------------

    def _open_output(self) -> None:
        os.makedirs(self.evidence_dir, exist_ok=True)
        pid = os.getpid()
        safe_worker = "".join(
            character if character.isalnum() or character in "-_." else "_"
            for character in self.worker
        )
        self.output_path = os.path.join(
            self.evidence_dir,
            f"{safe_worker}.{pid}.{self.output_token}.mmap",
        )
        # Readable outside a container, whose user (root) owns it there.
        mode = 0o644 if os.environ.get(CONTAINER_ENV) == "1" else 0o600
        descriptor = os.open(self.output_path, os.O_RDWR | os.O_CREAT | os.O_EXCL, mode)
        try:
            os.ftruncate(descriptor, TRANSPORT_INITIAL_CAPACITY)
            output = _open_transport(descriptor, TRANSPORT_INITIAL_CAPACITY)
        except Exception:
            os.close(descriptor)
            raise
        self.output_descriptor = descriptor
        self.output = output
        self.output_capacity = TRANSPORT_INITIAL_CAPACITY
        self.output_cursor = TRANSPORT_HEADER_SIZE
        self.output_pid = pid
        self.dropped_records = 0
        # "<8sIIQQQ24x": magic, version, header size, capacity, dropped, pid.
        _transport_write(
            output,
            0,
            TRANSPORT_MAGIC
            + TRANSPORT_VERSION.to_bytes(4, "little")
            + TRANSPORT_HEADER_SIZE.to_bytes(4, "little")
            + self.output_capacity.to_bytes(8, "little")
            + bytes(8)
            + pid.to_bytes(8, "little")
            + bytes(24),
        )
        self._write_record(
            {
                "t": "process",
                "v": EVIDENCE_VERSION,
                "run": self.run_id,
                "pid": pid,
                "worker": self.worker,
                "python": sys.version.split()[0],
                "executable": sys.executable,
                "argv": sys.argv,
            }
        )
        context = self.context.get()
        identity = self.identities.get(context)
        if context and identity is not None:
            # A forked child inherits the active ContextVar and identity table,
            # but its new transport needs a local declaration before its first
            # hit can reference that context.
            self._write_record({"t": "phase", "ctx": context, "at": _now_ms(), **identity})

    def _close_output(self) -> None:
        output = self.output
        descriptor = self.output_descriptor
        self.output = None
        self.output_descriptor = None
        self.output_path = None
        self.output_capacity = 0
        self.output_cursor = TRANSPORT_HEADER_SIZE
        self.output_pid = None
        if output is not None:
            # No sync: what a mapping or a positioned write stored is in the
            # page cache, where the reader finds it however this process ends
            # (see `_FileOutput.flush`). msync on Linux wrote the transport
            # to disk twice per interpreter.
            output.close()
        if descriptor is not None:
            os.close(descriptor)

    def _ensure_process_output(self) -> None:
        if self.output_pid == os.getpid() and self.output is not None:
            return
        # A fork inherits the parent's Python objects and mapping. It must not
        # append through the parent's transport: rotate to a child-owned file
        # on the first post-fork record instead.
        if self.output is not None or self.output_descriptor is not None:
            self._close_output()
        self._open_output()

    @staticmethod
    def _checksum(payload: bytes) -> int:
        # CRC-32 in C. FNV-1a in a Python loop cost two microseconds of every
        # record's five; the reader tells the two apart by transport version.
        return zlib.crc32(payload)

    def _grow_output(self, required: int) -> bool:
        if self.output is None or self.output_descriptor is None:
            return False
        capacity = self.output_capacity
        while capacity < required and capacity < TRANSPORT_MAX_CAPACITY:
            capacity = min(capacity * 2, TRANSPORT_MAX_CAPACITY)
        if capacity < required:
            return False
        was_file = isinstance(self.output, _FileOutput)
        self.output.close()
        os.ftruncate(self.output_descriptor, capacity)
        self.output = (_open_transport(self.output_descriptor, capacity) if was_file
                       else mmap.mmap(self.output_descriptor, capacity, access=mmap.ACCESS_WRITE))
        self.output_capacity = capacity
        _transport_write(self.output, 16, capacity.to_bytes(8, "little"))
        return True

    def _write_record(self, record: dict) -> None:
        self._write_payload(_json_text(record).encode("ascii"))

    def _json_id(self, text: str) -> bytes:
        # The JSON spelling of a string the records repeat -- an obligation,
        # a test id, a phase name -- once. The hot records are templates
        # these fill in; encoding a dict for each was most of their cost.
        encoded = self._id_json.get(text)
        if encoded is None:
            encoded = self._id_json[text] = _json_string(str(text)).encode("ascii")
        return encoded

    def _write_hit(self, context: int, obligation: str) -> None:
        # Byte for byte what `_write_record` produces for the same dict: keys
        # sorted, no spaces. The reader does not know the difference.
        self._write_payload(b'{"ctx":%d,"id":%s,"t":"hit"}' % (context, self._json_id(obligation)))

    def _write_vector(self, context: int, decision_id: str, digits: str, outcome: bool) -> None:
        self._write_payload(
            b'{"ctx":%d,"id":%s,"o":%d,"t":"dec","v":"%s"}'
            % (context, self._json_id(decision_id), 1 if outcome else 0, digits.encode("ascii"))
        )

    def _write_payload(self, payload: bytes) -> None:
        output = self.output
        if output is None:
            raise RuntimeError("Python evidence transport is not open")
        length = len(payload)
        cursor = self.output_cursor
        end = cursor + TRANSPORT_RECORD_HEADER_SIZE + length
        next_cursor = (end + 7) & ~7
        if length > TRANSPORT_MAX_RECORD_SIZE or (
            next_cursor > self.output_capacity and not self._grow_output(next_cursor)
        ):
            self._drop_record()
            return
        output = self.output
        # All of the frame but its first byte, in one piece: its length and
        # checksum, four bytes of nothing, the payload and what aligns the next.
        frame = (length | self._checksum(payload) << 32).to_bytes(12, "little") + payload + _PADDING[next_cursor - end]
        # The first byte commits it, and is deliberately last. A killed process
        # can leave bytes in an uncommitted frame, which the Rust reader
        # ignores; it cannot expose a committed record with a missing payload.
        if type(output) is not _FileOutput:
            output[cursor + 4 : next_cursor] = frame
            output[cursor] = 1
        else:
            if next_cursor > TRANSPORT_MAP_AFTER_BYTES and not output.map_failed:
                try:
                    self.output = mmap.mmap(self.output_descriptor, self.output_capacity, access=mmap.ACCESS_WRITE)
                except (OSError, ValueError):
                    # Mapping is optional: keep writing valid evidence if the
                    # process cannot reserve another contiguous address range.
                    output.map_failed = True
            # Commit only after every byte was accepted by the kernel. A short
            # write is retried; an interrupted frame remains uncommitted.
            output.write_at(cursor, bytes(4) + frame)
            output.write_at(cursor, b"\x01")
        self.output_cursor = next_cursor

    def _drop_record(self) -> None:
        self.dropped_records += 1
        if self.output is not None:
            _transport_write(self.output, 24, self.dropped_records.to_bytes(8, "little"))

    def _record(self, record: dict) -> None:
        with self.lock:
            # Close stops observing before it closes the transport, so nothing
            # new is scheduled after it. A callback already running on another
            # thread when close began waits on this lock and arrives here once
            # the transport is gone. Reopening it would rebuild the very path
            # close left on disk -- same worker, same pid, the same token -- and
            # O_EXCL refuses that, which surfaced as a traceback in a suite
            # whose daemon threads outlived its tests. What a thread runs after
            # every atexit handler belongs to no test, so it is not recorded.
            if self.closed:
                return
            self._ensure_process_output()
            self._write_record(record)

    def _record_payload(self, payload: bytes) -> None:
        """`_record` for a record already spelled as JSON bytes."""
        with self.lock:
            if self.closed:
                return
            self._ensure_process_output()
            self._write_payload(payload)

    def flush(self) -> None:
        # Both positioned writes and shared mmap writes reach the kernel page
        # cache immediately; syncing adds latency without improving SIGKILL
        # survival, so nothing is synced, at a phase or at close.
        return

    def limitation(self, identifier: str, reason: str, file: str | None = None, obligation: str | None = None) -> None:
        key = (identifier, file, obligation)
        with self.lock:
            if key in self.reported_limitations:
                return
            self.reported_limitations.add(key)
            record = {"t": "limitation", "id": identifier, "reason": reason}
            if file is not None:
                record["file"] = file
            if obligation is not None:
                record["obligation"] = obligation
            self._record(record)

    # -- identity -----------------------------------------------------------

    def set_worker(self, worker: str) -> None:
        with self.lock:
            if worker != self.worker:
                self.worker = worker
                self._record({"t": "worker", "worker": worker})

    def switch(self, identity: dict | None) -> int:
        """Enter a test phase (or background when `identity` is None).

        Allocates a process-local context id, records the identity it stands
        for, hands the new phase a slot of its own, and harvests that of the
        phase it leaves, unless something started there still holds it.
        """
        began = time.perf_counter() if TIMING else 0.0
        try:
            return self._switch(identity)
        finally:
            if TIMING:
                _timing["switch"][0] += 1
                _timing["switch"][1] += time.perf_counter() - began

    def _switch(self, identity: dict | None) -> int:
        with self.lock:
            if identity is None:
                context = 0
            else:
                context = self.next_context
                self.next_context += 1
                stored = {
                    "worker": identity.get("worker", self.worker),
                    "test": identity["test"],
                    "retry": int(identity.get("retry", 0)),
                    "phase": identity["phase"],
                }
                self.identities[context] = stored
                text = self._json_id
                attempt = (stored["retry"], stored["test"], stored["worker"])
                known, shared = self._phase_shared
                if attempt != known:
                    shared = b',"retry":%d,"t":"phase","test":%s,"worker":%s}' % (attempt[0], text(attempt[1]), text(attempt[2]))
                    self._phase_shared = (attempt, shared)
                self._record_payload(b'{"at":%d,"ctx":%d,"phase":%s%s' % (_now_ms(), context, text(stored["phase"]), shared))
            # Usually the last reference to the slot of the phase it leaves,
            # which is harvested and free again below.
            self.hits_var.set(self._new_hits(context))
            self._reclaim()
            # What holds it beside the slots is each function still running.
            holding = _getrefcount(self.last) - self.last_refs - len(self.live_slots)
            if holding > 0:
                self._leave_slots(sys._getframe(1), holding)
                self._reclaim()
            self.context.set(context)
            if self.pending_values:
                self._flush_values()
            self.values.set(_ValueState(context) if context else self.background_values)
        return context

    def current_identity(self) -> dict | None:
        return self.identities.get(self.context.get())

    def assertion(self) -> bool:
        """The first assertion of a call phase.

        Every first sighting the phase recorded so far already carries its
        context; the marker says they ran before an assertion, and the report
        links them to it once the phase passes. Returns whether this call
        wrote the marker: later assertions of the phase cost one set lookup.
        """
        context = self.context.get()
        if context == 0 or context in self.asserted:
            return False
        with self.lock:
            if context in self.asserted:
                return False
            identity = self.identities.get(context)
            if identity is None or identity.get("phase") != "call":
                return False
            self.asserted.add(context)
            # What the phase observed so far goes out ahead of the marker:
            # the reader credits the assertion with the records before it.
            array = self.hits_var.get()
            if isinstance(array, _LazyHits):
                array = array.resolved
            if isinstance(array, _Hits) and array.context == context:
                self._harvest(array)
            self._record_payload(b'{"ctx":%d,"t":"assert"}' % context)
        return True

    def child_environment(self) -> dict:
        """Environment additions that carry the current phase into a child
        interpreter. `PYTHONPATH` and the plan variables already inherit."""
        identity = self.current_identity()
        if identity is None:
            return {}
        return {CONTEXT_ENV: _json_text({key: identity[key] for key in sorted(identity)})}

    def outcome(self, worker: str, test: str, retry: int, phase: str, outcome: str, xfail: bool, runner: str = "pytest", file: "str | None" = None, tags: "list[str] | None" = None) -> None:
        """`file` is where the runner says the test is defined.

        An assertion map selects tests by source file and name, and a runner
        identity alone -- a dotted module path, a pytest node id -- is not a
        path. An adapter that cannot name the file leaves it None and the
        report falls back to deriving one from the identity.
        """
        text = self._json_id
        attempt = (worker, test, retry, runner, file, tags)
        known, head, tail = self._outcome_shared
        if attempt != known:
            head = b'{"file":%s,"outcome":' % text(file) if file else b'{"outcome":'
            tail = b',"retry":%d,"runner":%s,"t":"outcome",%s"test":%s,"worker":%s,"xfail":' % (
                int(retry),
                text(runner),
                b'"tags":[%s],' % b",".join(text(tag) for tag in tags) if tags else b"",
                text(test),
                text(worker),
            )
            self._outcome_shared = (attempt, head, tail)
        self._record_payload(
            b"".join((head, text(outcome), b',"phase":', text(phase), tail, b"true}" if xfail else b"false}"))
        )

    # -- observation --------------------------------------------------------

    def _hit(self, context: int, obligation: str) -> None:
        """A hit a probe cannot store: what a wide decision's vector implies. Written at once, so it is
        exactly as durable as a slot byte."""
        key = (context, obligation)
        if key in self.seen_hits:
            return
        with self.lock:
            if key in self.seen_hits:
                return
            self.seen_hits.add(key)
            # Same guard against a record after close as `_record`.
            if self.closed:
                return
            self._ensure_process_output()
            self._write_hit(context, obligation)

    def _value(self, site: str, outcome: str, state: _ValueState | None = None) -> None:
        """One outcome of a mutant's value probe in the current context,
        written once per site and outcome, as a first hit is."""
        if state is None:
            state = self.values.get()
        outcomes = state.seen.get(site)
        if outcomes is None:
            outcomes = state.seen[site] = set()
        elif outcome in outcomes:
            return
        outcomes.add(outcome)
        if outcome not in _DECISIVE:
            state.buffer.append((site, outcome))
            if not state.pending:
                state.pending = True
                self.pending_values.append(state)
            return
        with self.lock:
            if self.closed:
                return
            self._ensure_process_output()
            self._write_payload(
                b'{"ctx":%d,"id":%s,"o":"%s","t":"cmp"}' % (state.context, self._json_id(site), outcome.encode("ascii"))
            )

    def _flush_values(self) -> None:
        """The outcomes contexts saw and have not written, a record of many
        each."""
        with self.lock:
            pending, self.pending_values = self.pending_values, []
            for state in pending:
                buffer, state.buffer = state.buffer, []
                state.pending = False
                if self.closed or not buffer:
                    continue
                self._ensure_process_output()
                text = self._json_id
                for start in range(0, len(buffer), _BATCH):
                    entries = b",".join(
                        b'[%s,"%s"]' % (text(site), outcome.encode("ascii"))
                        for site, outcome in buffer[start:start + _BATCH]
                    )
                    self._write_payload(b'{"ctx":%d,"t":"cmps","v":[%s]}' % (state.context, entries))

    def _infected(self, site: str, state: _ValueState | None = None, guards: list | None = None, index: int = 0) -> None:
        """A mutant of `site` gives another value: recorded, and the site's
        probe is decided for the rest of the process. Such a mutant is
        infected, so no verdict waits on the site; a later test that runs it
        records nothing there, which reads as unknown and keeps the test a
        candidate, never as not infected or not reached."""
        self._value(site, "differs", state)
        self.decided.add(site)
        _set_guard(guards, index)

    def _mutant_compare(self, site: str, op: str, a, b):
        """A relational comparison a boundary mutant changes: the operands'
        relation, where they are numbers, strings or bytes."""
        if site in self.decided:
            return getattr(_operator, op)(a, b)
        state = self.values.get()
        try:
            result = getattr(_operator, op)(a, b)
        except BaseException:
            self._value(site, "other", state)
            raise
        ta, tb = type(a), type(b)
        if (ta in _ORDERED_NUMBERS and tb in _ORDERED_NUMBERS) or (ta is tb and ta in (str, bytes)):
            if a < b:
                relation = "lt"
            elif a == b:
                relation = "eq"
            elif a > b:
                relation = "gt"
            else:
                relation = "unordered"
            self._value(site, relation, state)
            if relation == "eq":
                # Equal operands are where the boundary mutant differs.
                self.decided.add(site)
        else:
            self._value(site, "other", state)
        return result

    def _mutant_arith(self, site: str, op: str, mutated: str, a, b, guards: list | None = None, index: int = 0):
        """A binary operation whose operator a mutant swaps: whether the
        swapped operator gives the same value, where both operands are
        built-in values the swapped one cannot run code of."""
        if site in self.decided:
            _set_guard(guards, index)
            return getattr(_operator, op)(a, b)
        try:
            result = getattr(_operator, op)(a, b)
        except BaseException:
            # The mutant may not raise: a difference, at worst.
            self._infected(site, guards=guards, index=index)
            raise
        if type(a) not in _PLAIN or type(b) not in _PLAIN:
            self._value(site, "other")
            return result
        if mutated in ("__lshift__", "__rshift__") and type(b) is int and type(a) in (int, bool) and b > 4096:
            # A shift by this much: both are 0 where `a` is, and differ
            # otherwise; the mutant's value is not worked out.
            if a == 0:
                self._value(site, "same")
            else:
                self._infected(site, guards=guards, index=index)
            return result
        try:
            changed = getattr(_operator, mutated)(a, b)
        except Exception:
            self._infected(site, guards=guards, index=index)
            return result
        if _same(result, changed):
            self._value(site, "same")
        else:
            self._infected(site, guards=guards, index=index)
        return result

    def _mutant_none(self, site: str, value, guards: list | None = None, index: int = 0):
        """A value a mutant replaces with `None`: the same only where it is."""
        if site in self.decided:
            _set_guard(guards, index)
            return value
        if value is None:
            self._value(site, "same")
        else:
            self._infected(site, guards=guards, index=index)
        return value

    def _mutant_sign(self, site: str, op: str, mutated: str, operand):
        result = getattr(_operator, op)(operand)
        if site in self.decided:
            return result
        if type(operand) not in _NUMBERS:
            self._value(site, "other")
            return result
        if _same(result, getattr(_operator, mutated)(operand)):
            self._value(site, "same")
        else:
            self._infected(site)
        return result

    def _mutant_method(self, site: str, receiver, name: str, mutated: str):
        """A string method a mutant swaps: the method the program calls,
        comparing its result with the swapped method's where the receiver is
        a built-in string, whose methods run no code of the program's."""
        method = getattr(receiver, name)
        if site in self.decided:
            return method
        if type(receiver) not in (str, bytes):
            self._value(site, "other")
            return method
        swapped = getattr(receiver, mutated)
        record, infected = self._value, self._infected

        def call(*arguments, **keywords):
            try:
                result = method(*arguments, **keywords)
            except BaseException:
                record(site, "other")
                raise
            try:
                changed = swapped(*arguments, **keywords)
            except Exception:
                infected(site)
                return result
            if _same(result, changed):
                record(site, "same")
            else:
                infected(site)
            return result

        return call

    def _mutant_test(self, false_site, true_site, value):
        """A conditional's test, which the mutants force false (`and False`)
        or true (`or True`): each is the same where the test already was."""
        decided = self.decided
        if (false_site is None or false_site in decided) and (true_site is None or true_site in decided):
            return value
        if type(value) not in _TRUTHY:
            for site in (false_site, true_site):
                if site is not None and site not in decided:
                    self._value(site, "other")
            return value
        # The mutant that forces the test the other way differs.
        same, differs = (true_site, false_site) if value else (false_site, true_site)
        if same is not None and same not in decided:
            self._value(same, "same")
        if differs is not None and differs not in decided:
            self._infected(differs)
        return value

    def _wide_vector(self, context: int, d: int, mask: int, outcome: bool) -> None:
        """A vector of a decision too wide for a region: recorded at once."""
        decision = self._decision(d)
        digits = _digits(mask, decision.width)
        key = (context, decision.id, digits)
        if key in self.seen_vectors:
            return
        with self.lock:
            if key in self.seen_vectors:
                return
            self.seen_vectors.add(key)
            if self.closed:
                return
            self._ensure_process_output()
            self._write_vector(context, decision.id, digits, outcome)
        implied: list = []
        decision.implied(digits, outcome, implied)
        for identifier in implied:
            self._hit(context, identifier)

    def _relative_path(self, filename: str) -> str | None:
        cached = self.path_cache.get(filename, self)
        if cached is not self:
            return cached
        relative = None
        if filename and not filename.startswith("<"):
            candidates = [filename]
            if not os.path.isabs(filename):
                candidates.append(os.path.join(os.getcwd(), filename))
            for candidate in candidates:
                try:
                    real = self._realpath(candidate)
                except OSError:
                    continue
                for root in self.roots:
                    if real == root or real.startswith(root + os.sep):
                        self.under_root = True
                        relative = real[len(root) + 1 :].replace(os.sep, "/")
                        if relative in self.probe_files or relative in self.probe_sites:
                            break
                        relative = None
                if relative is not None:
                    break
            if relative is None and self.container_map is not None:
                try:
                    relative = self._mapped_relative(self._realpath(filename if os.path.isabs(filename) else os.path.join(os.getcwd(), filename)))
                except OSError:
                    relative = None
            elif relative is None and self.container_candidates:
                relative = self._container_relative(filename)
        self.path_cache[filename] = relative
        return relative

    def _container_relative(self, filename: str) -> str | None:
        """A file of the copy in an image built from it.

        A Dockerfile copies the copy's files to a path of its own, and may
        move them (`COPY backend/app/ ./app/`): an image file and a planned
        file that end alike, a directory and the name at least, give the
        image's prefix for the copy's. The pair is taken only if at least
        three of the planned files under that prefix (all, when fewer) are at
        their places in the image too: one generic name, a dependency's
        `utils.py`, is never taken for the project's.
        """
        try:
            real = self._realpath(filename if os.path.isabs(filename) else os.path.join(os.getcwd(), filename))
        except OSError:
            return None
        parts = real.split(os.sep)
        planned_files = list(self.probe_files)
        for relative in self.container_candidates.get(parts[-1], []):
            planned = relative.split("/")
            shared = 0
            while shared < min(len(parts), len(planned)) and parts[-1 - shared] == planned[-1 - shared]:
                shared += 1
            if shared < 2:
                continue
            image_prefix = os.sep.join(parts[:-shared])
            copy_prefix = "/".join(planned[:-shared])
            if (image_prefix, copy_prefix) in self.container_tried:
                continue
            self.container_tried.add((image_prefix, copy_prefix))
            under = [name for name in planned_files if not copy_prefix or name.startswith(copy_prefix + "/")][:64]
            need = min(3, len(under))
            if need and sum(
                os.path.isfile(os.path.join(image_prefix, *name[len(copy_prefix) :].lstrip("/").split("/")))
                for name in under
            ) >= need:
                self.container_map = (image_prefix, copy_prefix)
                self.container_candidates = None
                return relative
        return None

    def _mapped_relative(self, real: str) -> str | None:
        image_prefix, copy_prefix = self.container_map
        if not real.startswith(image_prefix + os.sep):
            return None
        rest = real[len(image_prefix) + 1 :].replace(os.sep, "/")
        relative = f"{copy_prefix}/{rest}" if copy_prefix else rest
        return relative if relative in self.probe_files or relative in self.probe_sites else None

    def _realpath(self, path: str) -> str:
        """`os.path.realpath`, resolving each directory once.

        realpath checks every component of every path it is given, and the
        start-up scan hands it the file of every module already imported:
        a thousand `lstat` calls for a few dozen directories. Only the file
        itself is checked per call, and resolved again if it is a link.
        """
        directory, name = os.path.split(os.path.abspath(path))
        real = self.real_directories.get(directory)
        if real is None:
            real = self.real_directories[directory] = os.path.realpath(directory)
        joined = os.path.join(real, name)
        return os.path.realpath(joined) if os.path.islink(joined) else joined

    # -- slots ----------------------------------------------------------------

    def _decision(self, d: int) -> _Decision:
        if d not in self.loaded_decisions:
            self.loaded_decisions[d] = _Decision(*self.probe_decisions[d])
        return self.loaded_decisions[d]

    def _write_layout(self) -> None:
        """The slot layout, once per run: every process numbers the same plan
        the same way, so the first to get here writes it for all of them."""
        path = os.path.join(self.evidence_dir, LAYOUT_NAME)
        if os.path.exists(path):
            return
        partial = f"{path}.{os.getpid()}.{self.output_token}.partial"
        # Encoded whole, in C: `json.dump` goes piece by piece, in Python.
        from json.encoder import JSONEncoder

        layout = JSONEncoder(separators=(",", ":")).encode(self.index.layout())
        with open(partial, "w", encoding="utf-8") as stream:
            stream.write(layout)
        try:
            os.replace(partial, path)
        except OSError:
            # Another process published the same layout first.
            if not os.path.exists(path):
                raise
            try:
                os.unlink(partial)
            except OSError:
                pass

    def _create_slot(self) -> _Hits:
        # A slot is named after its process's transport, which the reader
        # reads first: the phases a slot's context stands for are declared there.
        self._ensure_process_output()
        stem = f"{self.output_path[: -len('.mmap')]}.{self.next_slot}"
        self.next_slot += 1
        global _posixshmem
        if _posixshmem is None:
            try:
                import _posixshmem
            except ImportError:
                _posixshmem = False
        # A container's shared memory is not the run's: there a slot is a
        # file in the mounted evidence directory, readable outside it.
        in_container = os.environ.get(CONTAINER_ENV) == "1"
        if _posixshmem and not in_container:
            try:
                return self._create_shared_slot(stem)
            except OSError:
                pass
        path = stem + SLOT_SUFFIX
        descriptor = os.open(
            path,
            os.O_RDWR | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0),
            0o644 if in_container else 0o600,
        )
        try:
            os.ftruncate(descriptor, self.slot_bytes)
            slot = _Hits(descriptor, self.slot_bytes, access=mmap.ACCESS_WRITE)
        except Exception:
            os.close(descriptor)
            raise
        slot[8:16] = self.slot_tag
        slot.path = path
        slot.descriptor = descriptor
        slot.shared = None
        return slot

    def _create_shared_slot(self, stem: str) -> _Hits:
        """A slot in a shared memory object, named in `<stem>.shm` first: a
        process killed before the object exists leaves a name the reader
        finds nothing under, never an object nothing names. macOS allows
        31 bytes of name."""
        name = "/scv%x.%s.%d" % (os.getpid(), self.shared_token, self.next_slot)
        path = stem + SHARED_SLOT_SUFFIX
        descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            # The size too: macOS rounds a shared memory object up to a page.
            os.write(descriptor, b"%s %d" % (name.encode("ascii"), self.slot_bytes))
        finally:
            os.close(descriptor)
        descriptor = _posixshmem.shm_open(name, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            os.ftruncate(descriptor, self.slot_bytes)
            slot = _Hits(descriptor, self.slot_bytes, access=mmap.ACCESS_WRITE)
        except Exception:
            os.close(descriptor)
            _posixshmem.shm_unlink(name)
            raise
        slot[8:16] = self.slot_tag
        slot.path = path
        slot.descriptor = descriptor
        slot.shared = name
        return slot

    def _sink(self, context: int) -> _Sink:
        sink = _Sink(self.slot_bytes)
        sink.context = context
        sink.states = [None] * len(self.probe_decisions)
        return sink

    def _new_hits(self, context: int):
        return _LazyHits(self, context)

    def _allocate_hits(self, context: int):
        if self.closed:
            return self._sink(context)
        try:
            slot = self.free_slots.pop() if self.free_slots else self._create_slot()
        except Exception as error:  # noqa: BLE001 - measurement must never break the run
            self.limitation(
                "python-slot-unavailable",
                f"could not map a slot for a test phase ({error!r}); what it executed was not observed",
            )
            return self._sink(context)
        slot.context = context
        slot.recorded = b""
        slot.states = [None] * len(self.probe_decisions)
        slot[0:8] = context.to_bytes(8, "little")
        marks = [False] * self.slot_bytes if len(self.live_slots) < self.mark_limit else _Always()
        slot.seen = (marks, self.last, slot)
        self.live_slots.append(slot)
        return slot

    @staticmethod
    def _holders(items: list, index: int) -> int:
        return _getrefcount(items[index])

    def _leave_slots(self, frame, holding: int) -> None:
        """Have the functions that are running here, `holding` of them at most,
        fetch the slot for every hit from now on: the one each took as it
        began is that of the context it began in, and their next hits are
        another's."""
        import supercov_probes

        stands_in = {
            supercov_probes.OWN: _Current(self.hits_var.get),
            supercov_probes.LAST: _Always(),
            supercov_probes.MARK: None,
        }
        while frame is not None and holding > 0:
            code = frame.f_code
            names = self.held_names.get(code)
            if names is None:
                names = tuple(
                    (name, name[name.rfind("_") :])
                    for name in code.co_varnames
                    if name.startswith("_scv_") and name.endswith(tuple(stands_in))
                )
                self.held_names[code] = names
            if names:
                held = frame.f_locals
                for name, end in names:
                    if name in held:
                        holding -= held[name] is self.last
                        held[name] = stands_in[end]
                if sys.version_info < (3, 13):
                    # There `f_locals` is a copy.
                    import ctypes

                    ctypes.pythonapi.PyFrame_LocalsToFast(ctypes.py_object(frame), ctypes.c_int(0))
            frame = frame.f_back

    def _reclaim(self) -> None:
        """Free every slot nothing but this list holds any more -- no
        context, thread or suspended task -- after recording what it holds."""
        live = self.live_slots
        index = 0
        while index < len(live):
            if self._holders(live, index) <= self.free_refs:
                slot = live.pop(index)
                self._harvest(slot, free=True)
                slot.seen = None
                self.free_slots.append(slot)
            else:
                index += 1

    def _after_fork_in_child(self) -> None:
        # The inherited slots are the parent's pages: harvesting or reusing
        # them here would clear or overwrite what the parent observed. The
        # child starts its own transport and gives the forking context a slot
        # of its own. A lock some other parent thread held cannot be released
        # in a child that has no such thread.
        self.lock = _thread.RLock()
        self.live_slots = []
        self.free_slots = []
        # The parent writes what its contexts saw; the child only what it
        # sees itself.
        self.pending_values = []
        for state in [self.background_values, self.values.get()]:
            state.buffer = []
            state.pending = False
        if self.closed or self.hits_var is None:
            return
        current = self.hits_var.get()
        # A fresh Context() in the child also needs a child-owned default,
        # even if the parent's background reservation was already resolved.
        self.background_hits.resolved = None
        try:
            self.hits_var.set(self._new_hits(current.context))
            self._leave_slots(sys._getframe(1), sys.maxsize)
        except Exception:  # noqa: BLE001 - never break the child
            pass

    def _harvest(self, slot: _Hits, free: bool = False) -> None:
        """Hand what a slot holds to the transport, and clear one that is
        `free`: that nothing else holds, so that nothing stores into it here.

        A record is the slot's blocks with a set byte in them, each after its
        place, plain or compressed; the reader turns each byte into its obligation or
        vector through the layout, exactly as it reads a slot a killed
        process left behind. Every step is C's, and none is paid per hit.

        A slot something holds keeps its bytes: clearing them here could clear
        what another thread stored since the copy. They are recorded again
        when it is free, unless nothing was stored since: most tests end with
        the assertion that had their slot recorded.
        """
        if STUB == "harvest":
            return
        began = time.perf_counter() if TIMING else 0.0
        find = slot.find
        index = find(b"\x01", self.slot_header)
        if index == -1:
            return
        if len(slot) <= HARVEST_WHOLE_BYTES:
            hits = slot[index:]
            if free:
                slot[index:] = self.slot_zeros[index:]
            if hits != slot.recorded:
                with self.lock:
                    if not self.closed:
                        self._ensure_process_output()
                        context = slot.context.to_bytes(8, "little")
                        place = index.to_bytes(4, "little")
                        if self.output_cursor < HARVEST_PLAIN_BYTES:
                            self._write_payload(b"\2" + context + place + hits)
                        else:
                            self._write_payload(b"\3" + context + zlib.compress(place + hits, 1))
                        slot.recorded = hits
            if TIMING:
                _timing["harvest"][0] += 1
                _timing["harvest"][1] += time.perf_counter() - began
            return
        parts: list = []
        while index != -1:
            stop = index + HARVEST_BLOCK
            block = slot[index:stop]
            if free:
                slot[index:stop] = self.slot_zeros[: len(block)]
            parts.append(index.to_bytes(4, "little"))
            parts.append(block)
            index = find(b"\x01", stop)
        with self.lock:
            hits = b"".join(parts)
            if not self.closed and hits != slot.recorded:
                self._ensure_process_output()
                context = slot.context.to_bytes(8, "little")
                if self.output_cursor < HARVEST_PLAIN_BYTES and len(parts) <= HARVEST_CHUNK:
                    self._write_payload(b"\1" + context + hits)
                else:
                    for start in range(0, len(parts), HARVEST_CHUNK):
                        self._write_payload(b"\0" + context + zlib.compress(b"".join(parts[start : start + HARVEST_CHUNK]), 1))
                slot.recorded = hits
        if TIMING:
            _timing["harvest"][0] += 1
            _timing["harvest"][1] += time.perf_counter() - began

    # -- what the probes call -------------------------------------------------

    def _value_probe(self, k: int, value):
        """A lambda's entry: record and hand the value back unchanged."""
        self.hits_var.get()[k] = 1
        return value

    def _single_probe(self, start: int, value) -> bool:
        """A one-condition decision: its truth is its vector, one byte each."""
        truth = not not value
        self.hits_var.get()[start + truth] = 1
        return truth

    def _condition_probe(self, d: int, index: int, value, inverted: bool) -> bool:
        """One condition of a multi-condition decision: record its truth.

        Returns the operand's truth rather than the value: inside a decision
        only the truth is used, so the interpreter's own test runs on this
        bool and an object's `__bool__` is consulted exactly once, by us. The
        recorded value is the condition as written, `not` included; the
        source's own `not` then applies to what is returned, once.
        """
        truth = not not value
        states = self.hits_var.get().states
        state = states[d]
        if state is None:
            state = states[d] = _DecisionState()
        # Conditions arrive in index order within one evaluation; an index at
        # or before the last one seen is a nested evaluation of the decision.
        if index <= state.last:
            state.saved.append((state.mask, state.last))
            state.mask = 0
        state.last = index
        state.mask += (2 if truth != inverted else 1) * self.pow3[index]
        return truth

    def _decision_probe(self, d: int, value) -> bool:
        """A multi-condition decision's test evaluated: its vector is a byte."""
        outcome = not not value
        hits = self.hits_var.get()
        state = hits.states[d]
        if state is None:
            return outcome
        mask = state.mask
        if state.saved:
            state.mask, state.last = state.saved.pop()
        else:
            state.mask = 0
            state.last = -1
        start = self.regions[d]
        if start >= 0:
            hits[start + 2 * mask + outcome] = 1
        else:
            self._wide_vector(hits.context, d, mask, outcome)
        return outcome

    def _condition_value_probe(self, d: int, index: int, value, inverted: bool):
        """The interpreter still needs the value if this operand wins."""
        truth = self._condition_probe(d, index, value, inverted)
        # Common immutable builtins have no user truth method or side effects.
        if value is None or value is True or value is False or type(value) is str or type(value) is int:
            return value
        return _Tested(value, truth)

    def _decision_value_probe(self, d: int, value, short=None, slots=None):
        """A negation gives a boolean. For a chain, its last operand is
        marked only if the prefix completed without short-circuiting."""
        if short is None:
            self._decision_probe(d, value)
            return value
        evaluated, skipped = slots
        if type(value) is _Operand:
            self.hits_var.get()[evaluated] = 1
            return value.value
        self._decision_probe(d, short)
        self.hits_var.get()[skipped] = 1
        return value.value if type(value) is _Tested else value

    def _operand_probe(self, value):
        """A right operand of a standalone BoolOp was evaluated: its value,
        marked. The operator hands it on as it is, to `_boolop_probe`."""
        return _Operand(value)

    def _boolop_probe(self, operands: tuple, value):
        """A standalone BoolOp finished: a right operand whose mark did not
        come out was short-circuited, and so were those after it."""
        hits = self.hits_var.get()
        for evaluated, short_circuited in operands:
            if type(value) is _Operand:
                value = value.value
                hits[evaluated] = 1
            else:
                hits[short_circuited] = 1
        return value

    def _iter_probe(self, entered: int, zero: int, iterable, deferred=False):
        """Eager comprehensions over built-in containers can iterate directly.
        A subclass may provide its own length, truth or iteration method."""
        if not deferred:
            kind = type(iterable)
            if kind is list or kind is tuple or kind is str or kind is dict:
                self.hits_var.get()[entered if iterable else zero] = 1
                return iterable
        return _Iteration(iterable, self.hits_var, entered, zero)

    def _aiter_probe(self, entered: int, zero: int, iterable):
        # Get the async iterator now, including on Python 3.9 without aiter().
        # Its first item belongs to the context that asks for it.
        return self._async_items(entered, zero, (item async for item in iterable))

    async def _async_items(self, entered: int, zero: int, iterator):
        first = True
        async for item in iterator:
            if first:
                self.hits_var.get()[entered] = 1
                first = False
            yield item
        if first:
            self.hits_var.get()[zero] = 1

    def _site_probe(self, file: str, line: int) -> None:
        # The probe on an assertion line marks where the test's assertion
        # phase begins. Once a context has passed a line the call below is a
        # no-op for it, and a test asserting in a loop passes the same line
        # thousands of times.
        key = (self.context.get(), file, line)
        if key in self.probed_sites:
            return
        self.assertion()
        self.probed_sites.add(key)

    # -- installation ---------------------------------------------------------

    def _detect_unprobed(self, code, offset):
        """PY_START as a detector only: a planned file's code object the probe
        loader did not produce reached the interpreter another way. Every
        code object fires once and is then disabled."""
        probing = self.probing
        if probing is not None and id(code) not in probing.code_objects:
            relative = self._relative_path(code.co_filename)
            if relative is not None and relative in self.probe_files:
                self.limitation(
                    "python-probes-unobserved-module",
                    "measured code reached the interpreter by a path the import hook did not see, so its execution was not observed",
                    relative,
                )
        return _monitoring.DISABLE

    def __reduce__(self):
        # As a probe of a function that is pickled; see `pickled`.
        import supercov_instrument

        return supercov_instrument.pickled("value_probe")

    def _reduce_variable(self, variable):
        if variable is not self.hits_var:
            # Refused, as without Supercov.
            return variable.__reduce_ex__(2)
        import supercov_instrument

        return supercov_instrument.pickled("hits_get")

    def _install_probes(self) -> None:
        import supercov_probes

        self.probing = supercov_probes.install(
            self.probe_files,
            self._relative_path,
            os.path.join(self.root, ".supercov", "cache", "python"),
            {
                "hits_get": self.hits_var.get,
                "value_probe": self._value_probe,
                "condition_probe": self._condition_probe,
                "decision_probe": self._decision_probe,
                "condition_value_probe": self._condition_value_probe,
                "decision_value_probe": self._decision_value_probe,
                "single_probe": self._single_probe,
                "operand_probe": self._operand_probe,
                "boolop_probe": self._boolop_probe,
                "iter_probe": self._iter_probe,
                "aiter_probe": self._aiter_probe,
                "site_probe": self._site_probe,
                "mutant_compare": self._mutant_compare,
                "mutant_arith": self._mutant_arith,
                "mutant_none": self._mutant_none,
                "mutant_sign": self._mutant_sign,
                "mutant_method": self._mutant_method,
                "mutant_test": self._mutant_test,
                "mutant_decided": self.decided,
                "limitation": self.limitation,
            },
            self.probe_sites,
        )
        if _monitoring is not None and STUB != "detector":
            # The detector (3.12+): one PY_START per code object, then off.
            for candidate in (3, 4, 1):
                if _monitoring.get_tool(candidate) is None:
                    _monitoring.use_tool_id(candidate, "supercov")
                    self.tool_id = candidate
                    break
            if self.tool_id is not None:
                _monitoring.register_callback(self.tool_id, _monitoring.events.PY_START, self._detect_unprobed)
                self.registered_events = (_monitoring.events.PY_START,)
                _monitoring.set_events(self.tool_id, _monitoring.events.PY_START)

    def install(self) -> None:
        with self.lock:
            if self.output is not None:
                return
            self._open_output()
            self._write_layout()
            # A background reservation is the default, so even a fresh context
            # can allocate its slot on the first measured hit.
            self.background_hits = self._new_hits(0)
            self.hits_var = contextvars.ContextVar("supercov_hits", default=self.background_hits)
        self._install_probes()
        # A measured module imported before this point -- by a `.pth` file,
        # say -- ran without probes and will not be imported again. Named on
        # every interpreter, where the detector covers 3.12+ only for code
        # compiled past the import system later.
        for module in list(sys.modules.values()):
            filename = getattr(module, "__file__", None)
            relative = self._relative_path(filename) if isinstance(filename, str) else None
            if relative is not None and relative in self.probe_files:
                self.limitation(
                    "python-probes-unobserved-module",
                    "measured code was imported before Supercov installed, so its execution was not observed",
                    relative,
                )
        # CPython compiles an entry script in C, bypassing both the import
        # loader and builtins.compile. Detect this on 3.9–3.11 too, where
        # sys.monitoring cannot report the missed code object later.
        entry = sys.argv[0] if sys.argv else ""
        if entry and not entry.startswith("-"):
            relative = self._relative_path(entry)
            if relative is not None and relative in self.probe_files:
                self.limitation(
                    "python-probes-unobserved-module",
                    "a test ran this file as a script (python path/to/script.py), which CPython compiles "
                    "outside the import system, so what that run executed was not observed; lines shown "
                    "uncovered may have run there",
                    relative,
                )
        if hasattr(os, "register_at_fork"):
            os.register_at_fork(after_in_child=self._after_fork_in_child)
        inherited = os.environ.get(CONTEXT_ENV)
        if inherited:
            try:
                identity = _inherited_identity(inherited)
                if identity is not None:
                    self.switch(identity)
                    self.inherited_identity = self.current_identity()
            except (ValueError, KeyError, TypeError):
                self.limitation("python-inherited-context-invalid", "SUPERCOV_CONTEXT was not a valid Supercov identity")
        atexit.register(self.close)
        _install_propagation(self)
        def install_unittest(module):
            try:
                import supercov_unittest

                supercov_unittest.install(self)
            except Exception as error:  # noqa: BLE001 - the adapter must never break the interpreter
                self.limitation("python-unittest-adapter-unavailable", f"unittest adapter failed to install: {error!r}")

        self.probing.after_import("unittest", install_unittest)

        def install_pickling(module):
            module.pickle(contextvars.ContextVar, self._reduce_variable)

        self.probing.after_import("copyreg", install_pickling)

    def _stop_observing(self) -> None:
        # The detector's global event off and its callback withdrawn: nothing
        # is worth reporting about code first run during shutdown.
        if self.tool_id is None:
            return
        try:
            _monitoring.set_events(self.tool_id, 0)
            for event in self.registered_events:
                _monitoring.register_callback(self.tool_id, event, None)
        except Exception:  # noqa: BLE001 - shutdown must never raise into the interpreter
            pass

    def close(self) -> None:
        with self.lock:
            if self.closed:
                return
            self._stop_observing()
            for slot in self.live_slots:
                self._harvest(slot)
            # The exit marker is the transport's last record, so it is written
            # while the transport is open -- before `closed` turns every later
            # record away, this one included.
            self._flush_values()
            self._record({"t": "exit", "at": _now_ms()})
            self.closed = True
            self._close_output()
            slots = self.live_slots + self.free_slots
            self.live_slots = []
            self.free_slots = []
            unmatched = self.worker == "main" and bool(self.path_cache) and not self.under_root
        for slot in slots:
            # Everything a slot held is in the transport now. A daemon thread
            # can still write into it after this point, so it stays mapped,
            # and a zeroed layout tag tells the reader not to count what it
            # finds. The file stays too: a process that outlives the test
            # command -- multiprocessing's resource tracker -- closes while the
            # reader is listing the evidence, and a slot removed between the
            # listing and the read failed the whole run.
            try:
                slot[8:16] = b"\0" * 8
                os.close(slot.descriptor)
                if slot.shared is not None:
                    # Everything it held is in the transport; the kernel frees
                    # it once the mapping goes too.
                    _posixshmem.shm_unlink(slot.shared)
            except (OSError, ValueError):
                pass
        if unmatched and TIMING:
            # Every file the interpreter imported lay outside the measured
            # tree. That is what a run reports as zero coverage without a word
            # of explanation -- on Windows the root once carried a `\\?\`
            # prefix its files did not -- so name the root and one file that
            # missed it. This is diagnostic output only: a healthy child may
            # deliberately run nothing but stdlib code, and its stderr is
            # part of the program's observable behavior.
            sample = next(
                (name for name in self.path_cache if not name.startswith("<")),
                next(iter(self.path_cache)),
            )
            sys.stderr.write(
                f"[supercov] none of the {len(self.path_cache)} imported files lay under "
                f"the measured root {self.root}; for example {sample}\n"
            )
        if TIMING:
            sys.stderr.write(
                "[supercov:timing] "
                + " ".join(f"{name}={count} calls/{seconds * 1000:.0f}ms" for name, (count, seconds) in _timing.items())
                + f" slots={self.next_slot}\n"
            )


# -- causal context propagation ----------------------------------------------


SCOPE_HEADER = "x-supercov-scope"
SCOPE_COOKIES = ("__supercov_scope", "__supercov_scope_site")


def _request_identity(header):
    """The browser test a request names, as a phase identity, or None.

    `header(name)` reads one request header by its lower-case name. The
    Playwright runtime sends the test's scope as a header on the page's own
    requests and as a cookie on the app's hosts; it is the same query string
    either way (`v=1&r=...&w=...&t=...&k=...&a=...&i=...`).
    """
    from urllib.parse import parse_qs, unquote

    encoded = header(SCOPE_HEADER)
    if not encoded:
        for part in (header("cookie") or "").split(";"):
            name, _, value = part.strip().partition("=")
            if name in SCOPE_COOKIES and value:
                encoded = unquote(value)
                break
    if not encoded:
        return None
    values = {key: items[0] for key, items in parse_qs(encoded).items() if items}
    if values.get("v") != "1" or not values.get("t") or not values.get("w"):
        return None
    try:
        retry = int(values.get("a", "0"))
    except ValueError:
        return None
    return {
        "worker": "playwright:" + values["w"],
        "test": values["t"],
        "retry": retry,
        "phase": "call",
    }


def _inherited_identity(value):
    """The phase a parent process ran in, from `SUPERCOV_CONTEXT`: a Python
    parent's identity as JSON, or a JavaScript parent's carrier -- base64url
    JSON holding a Playwright test's scope, or no scope outside a test, when
    the child is no test's. Raises ValueError for anything else."""
    if value.startswith("{"):
        return _json_load(value)
    import base64

    carrier = _json_load(base64.urlsafe_b64decode(value + "=" * (-len(value) % 4)).decode("utf-8"))
    if not isinstance(carrier, dict) or carrier.get("version") != 1:
        raise ValueError("not a Supercov carrier")
    scope = carrier.get("scope")
    if not scope:
        return None
    return {
        "worker": "playwright:" + scope["workerId"],
        "test": scope["testId"],
        "retry": int(scope["retry"]),
        "phase": "call",
    }


def _environ_header(environ):
    """`header` for a WSGI environ."""
    return lambda name: environ.get("HTTP_" + name.upper().replace("-", "_"))


def _scope_header(scope):
    """`header` for an ASGI connection scope."""

    def header(name):
        wanted = name.encode("latin-1")
        for key, value in scope.get("headers") or ():
            if key.lower() == wanted:
                return value.decode("latin-1")
        return None

    return header


class _RequestBody:
    """A WSGI response body that runs as the request it answers: entered at
    its first chunk, left when it ends or is closed. The server's own code
    between chunks is not the project's and records nothing.

    `close` is forwarded, as WSGI requires of a wrapper; nothing else of the
    body is, so a server's `wsgi.file_wrapper` fast path falls back to
    iterating, which is what lets each chunk be measured as the request's.
    """

    def __init__(self, runtime, body, identity):
        self._runtime, self._body, self._identity = runtime, body, identity
        self._chunks = None
        self._leave = None

    def __iter__(self):
        return self

    def __next__(self):
        runtime = self._runtime
        if self._leave is None:
            self._leave = runtime.context.get()
            runtime.switch(self._identity)
        try:
            if self._chunks is None:
                self._chunks = iter(self._body)
            return next(self._chunks)
        except StopIteration:
            self._exit()
            raise

    def _exit(self):
        if self._leave is not None:
            leave, self._leave = self._leave, None
            self._runtime.switch(self._runtime.identities.get(leave))

    def close(self):
        close = getattr(self._body, "close", None)
        try:
            if close is not None:
                if self._leave is None:
                    self._leave = self._runtime.context.get()
                    self._runtime.switch(self._identity)
                close()
        finally:
            self._exit()


REQUEST_WORKER = "supercov-request"
_requests = itertools.count(1)
_in_request = contextvars.ContextVar("supercov_in_request", default=False)


def _enter_request(runtime, identity):
    """Run what follows as the test `identity` names; returns what to hand
    `_leave_request`, or None when there is nothing to leave: the request
    already runs as that test (a framework's entry point under the standard
    library's server).

    A request that names no test -- a webhook from a mock Supercov does not
    measure, a browser's request to a live server a pytest suite runs in a
    thread -- runs as a numbered request of its own, which the report gives
    to the test that was running when it came, if only one was. Not as the
    phase its thread was started in: a live server started in the first
    test's setup made every request that setup's. A process a test started
    stays that test's."""
    if identity is None:
        if _in_request.get() or runtime.inherited_identity is not None:
            return None
        identity = {"worker": REQUEST_WORKER, "test": str(next(_requests)), "retry": 0, "phase": "call"}
    elif runtime.current_identity() == identity:
        return None
    leave = runtime.context.get()
    runtime.switch(identity)
    return leave, _in_request.set(True)


def _leave_request(runtime, entered):
    if entered is not None:
        leave, token = entered
        runtime.switch(runtime.identities.get(leave))
        try:
            _in_request.reset(token)
        except (ValueError, RuntimeError):
            # Left from another context than it was entered in.
            _in_request.set(False)


def _install_propagation(runtime: Runtime) -> None:
    def install_threading(threading):
        if getattr(threading.Thread, "_supercov_patched", False):
            return
        original_start = threading.Thread.start

        def start_with_context(thread, *args, **kwargs):
            if not hasattr(thread, "_supercov_original_run"):
                context = contextvars.copy_context()
                original_run = thread.run
                thread._supercov_original_run = original_run

                def run_with_context():
                    try:
                        return context.run(original_run)
                    finally:
                        # The thread holds this function and this function
                        # the thread: a cycle only the collector would free,
                        # keeping the context -- and the test phase's slot --
                        # alive long after the thread ended.
                        thread.__dict__.pop("run", None)
                        thread.__dict__.pop("_supercov_original_run", None)

                thread.run = run_with_context
            return original_start(thread, *args, **kwargs)

        threading.Thread.start = start_with_context
        threading.Thread._supercov_patched = True

    def install_executor(module):
        executor_type = module.ThreadPoolExecutor
        if getattr(executor_type, "_supercov_patched", False):
            return
        original_submit = executor_type.submit

        def submit_with_context(executor, function, /, *args, **kwargs):
            context = contextvars.copy_context()
            return original_submit(executor, context.run, function, *args, **kwargs)

        executor_type.submit = submit_with_context
        executor_type._supercov_patched = True

    def install_subprocess(module):
        if getattr(module.Popen, "_supercov_patched", False):
            return
        original_init = module.Popen.__init__

        def init_with_context(process, *args, **kwargs):
            additions = runtime.child_environment()
            if additions:
                # env is Popen's eleventh positional parameter on every
                # supported CPython. Preserve that calling convention too.
                supplied = args[10] if len(args) > 10 else kwargs.get("env")
                environment = dict(os.environ if supplied is None else supplied)
                # An explicitly isolated environment cannot load this run's
                # observer. Do not add a stray context variable to it: callers
                # use env= to define exactly what their child receives.
                text_plan = environment.get(PLAN_ENV)
                bytes_plan = environment.get(PLAN_ENV.encode())
                if text_plan or bytes_plan:
                    for key, value in additions.items():
                        environment.pop(key, None)
                        environment.pop(key.encode(), None)
                        if bytes_plan and not text_plan:
                            environment[key.encode()] = value.encode()
                        else:
                            environment[key] = value
                    if len(args) > 10:
                        args = (*args[:10], environment, *args[11:])
                    else:
                        kwargs["env"] = environment
            original_init(process, *args, **kwargs)

        module.Popen.__init__ = init_with_context
        module.Popen._supercov_patched = True

    def install_multiprocessing(module):
        process_type = module.BaseProcess
        if getattr(process_type, "_supercov_patched", False):
            return
        original_process_start = process_type.start
        environment_lock = _thread.allocate_lock()

        def process_start_with_context(process, *args, **kwargs):
            additions = runtime.child_environment()
            if not additions:
                return original_process_start(process, *args, **kwargs)
            with environment_lock:
                previous = {key: os.environ.get(key) for key in additions}
                os.environ.update(additions)
                try:
                    return original_process_start(process, *args, **kwargs)
                finally:
                    for key, value in previous.items():
                        if value is None:
                            os.environ.pop(key, None)
                        else:
                            os.environ[key] = value

        process_type.start = process_start_with_context
        process_type._supercov_patched = True

    def install_http_server(module):
        """A request to a server built on the standard library's
        `BaseHTTPRequestHandler` runs as the browser test that sent it."""
        handler = module.BaseHTTPRequestHandler
        if getattr(handler, "_supercov_patched", False):
            return
        original_parse = handler.parse_request
        original_handle = handler.handle

        def parse_request(request_handler):
            # A connection kept alive carries the next request: the one
            # before it is left first, whichever test this one names.
            _leave_request(runtime, request_handler.__dict__.pop("_supercov_leave", None))
            parsed = original_parse(request_handler)
            if parsed:
                headers = request_handler.headers
                request_handler._supercov_leave = _enter_request(
                    runtime, _request_identity(lambda name: headers.get(name))
                )
            return parsed

        def handle(request_handler):
            try:
                return original_handle(request_handler)
            finally:
                _leave_request(runtime, request_handler.__dict__.pop("_supercov_leave", None))

        handler.parse_request = parse_request
        handler.handle = handle
        handler._supercov_patched = True

    def wsgi_entry(owner, attribute="__call__"):
        """Wrap a WSGI application's entry point, `(environ, start_response)`:
        the request runs as the test it names, under any server."""
        original = owner.__dict__.get(attribute)
        if original is None or getattr(original, "_supercov_patched", False):
            return

        def entry(application, environ, start_response):
            leave = _enter_request(runtime, _request_identity(_environ_header(environ)))
            try:
                body = original(application, environ, start_response)
                active = runtime.current_identity()
                # A streamed body runs as the server iterates it, after this
                # returns: each chunk runs as the request did.
                if active is None or isinstance(body, (list, tuple, bytes)):
                    return body
                return _RequestBody(runtime, body, active)
            finally:
                _leave_request(runtime, leave)

        entry._supercov_patched = True
        setattr(owner, attribute, entry)

    def asgi_entry(owner):
        """Wrap an ASGI application's `__call__(scope, receive, send)`."""
        original = owner.__dict__.get("__call__")
        if original is None or getattr(original, "_supercov_patched", False):
            return

        async def entry(application, scope, receive, send):
            identity = None
            if scope.get("type") in ("http", "websocket"):
                identity = _request_identity(_scope_header(scope))
            leave = _enter_request(runtime, identity)
            try:
                return await original(application, scope, receive, send)
            finally:
                _leave_request(runtime, leave)

        entry._supercov_patched = True
        owner.__call__ = entry

    def install_flask(module):
        wsgi_entry(module.Flask, "wsgi_app")

    def install_django_wsgi(module):
        wsgi_entry(module.WSGIHandler)

    def install_django_asgi(module):
        asgi_entry(module.ASGIHandler)

    def install_starlette(module):
        asgi_entry(module.Starlette)

    # Patched when a program first imports it: most interpreters a suite
    # launches never start a thread, and importing threading here cost each
    # of them a millisecond.
    # A server's requests, each run as the browser test that sent it.
    runtime.probing.after_import("http.server", install_http_server)
    runtime.probing.after_import("flask.app", install_flask)
    runtime.probing.after_import("django.core.handlers.wsgi", install_django_wsgi)
    runtime.probing.after_import("django.core.handlers.asgi", install_django_asgi)
    runtime.probing.after_import("starlette.applications", install_starlette)
    runtime.probing.after_import("threading", install_threading)
    runtime.probing.after_import("concurrent.futures.thread", install_executor)
    runtime.probing.after_import("subprocess", install_subprocess)
    runtime.probing.after_import("multiprocessing.process", install_multiprocessing)


# -- module-level singleton --------------------------------------------------

_RUNTIME: Runtime | None = None
_INSTALL_ERROR: str | None = None


def runtime() -> Runtime | None:
    return _RUNTIME


def _wait_for_the_plan() -> None:
    """Wait, in a process Supercov started while it was still reading the
    project (`early_start.rs`), until the plan is there."""
    gate = os.environ.pop("SUPERCOV_GATE", None)
    if gate is None:
        return
    with open(int(gate), "rb") as told:
        if not told.read(1):
            # The run ended before its command was to start.
            os._exit(1)


def install() -> Runtime | None:
    global _RUNTIME, _INSTALL_ERROR
    if _RUNTIME is not None or _INSTALL_ERROR is not None:
        return _RUNTIME
    plan_path = os.environ.get(PLAN_ENV)
    evidence_dir = os.environ.get(EVIDENCE_DIR_ENV)
    run_id = os.environ.get(RUN_ID_ENV)
    if not plan_path or not evidence_dir or not run_id:
        return None
    _wait_for_the_plan()
    if sys.version_info < (3, 9):
        _INSTALL_ERROR = f"Supercov requires CPython 3.9 or newer, found {sys.version.split()[0]}"
        sys.stderr.write(f"[supercov] {_INSTALL_ERROR}\n")
        return None
    try:
        instance = Runtime(plan_path, evidence_dir, run_id, os.environ.get(WORKER_ENV, "main"))
        instance.install()
    except Exception as error:  # noqa: BLE001 - never break the user's interpreter
        _INSTALL_ERROR = repr(error)
        sys.stderr.write(f"[supercov] Python runtime disabled: {_INSTALL_ERROR}\n")
        return None
    _RUNTIME = instance
    return instance
