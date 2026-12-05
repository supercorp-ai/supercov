"""Record CPython runs of the h11 drivers (h11conform.py) as JSON lines.

usage: python3 record.py <h11 source root> <out.jsonl>

Each line: {"fn": driver, "args": [...], "result": ..., "re": [...]}, values encoded as
None/bool/int/str/list as themselves and {"b": latin-1} bytes, {"ba": latin-1} bytearray,
{"t": [...]} tuples. "re" holds every regular-expression call h11 made during the case (the
translation treats `re` as untranslated code, answered from these records).
"""
import itertools
import json
import random
import sys

sys.path.insert(0, sys.argv[1])
sys.path.insert(0, __import__("os").path.dirname(__file__))

import h11  # noqa: E402,F401  (the package first, as an import of a submodule does)
import h11conform  # noqa: E402
from h11 import _events, _headers, _readers, _receivebuffer  # noqa: E402

CALLS = []


def enc(v):
    if v is None or isinstance(v, (bool, str)):
        return v
    if isinstance(v, int):
        return v
    if isinstance(v, bytes):
        return {"b": v.decode("latin-1")}
    if isinstance(v, bytearray):
        return {"ba": bytes(v).decode("latin-1")}
    if isinstance(v, tuple):
        return {"t": [enc(x) for x in v]}
    if isinstance(v, list):
        return [enc(x) for x in v]
    raise TypeError(f"cannot encode {type(v)}")


class RecPattern:
    def __init__(self, p):
        self.p = p

    def _rec(self, method, data, args):
        m = getattr(self.p, method)(data, *args)
        res = None
        if m is not None:
            res = {
                "gd": [[k, enc(v)] for k, v in m.groupdict().items()],
                "span": list(m.span(0)),
            }
        CALLS.append(
            {
                "pat": self.p.pattern.decode("latin-1"),
                "m": method,
                "data": bytes(data).decode("latin-1"),
                "args": list(args),
                "res": res,
            }
        )
        return m

    def fullmatch(self, data, *args):
        return self._rec("fullmatch", data, args)

    def match(self, data, *args):
        return self._rec("match", data, args)

    def search(self, data, *args):
        return self._rec("search", data, args)


for mod, names in [
    (_headers, ["_content_length_re", "_field_name_re", "_field_value_re"]),
    (_readers, ["header_field_re", "obs_fold_re", "request_line_re", "status_line_re", "chunk_header_re"]),
    (_events, ["method_re", "request_target_re"]),
    (_receivebuffer, ["blank_line_regex"]),
]:
    for n in names:
        setattr(mod, n, RecPattern(getattr(mod, n)))

rng = random.Random(1234)
cases = []


def case(fn, *args):
    cases.append((fn, list(args)))


# --- bytesify -----------------------------------------------------------------------------
for x in [b"abc", "abc", bytearray(b"xy"), "", b"", "café", 10, True, b"\x00\xff"]:
    case("bytesify_case", x)

# --- headers: inputs from h11's tests plus edge cases ---------------------------------------
NAMES = [b"Host", b"host", b"Content-Length", b"content-length", b"Transfer-Encoding",
         b"Connection", b"X-Foo", b"Expect", b"foo bar", b"", b"a:b", "Host", "Content-Type",
         b"X-\xff", b"UPGRADE", b"content-Length"]
VALUES = [b"example.org", b"10", b" 10 ", b"10, 10", b"10,11", b"chunked", b"Chunked",
          b"gzip", b"keep-alive", b"close", b"Keep-Alive, Close", b"", b"  ", b"a\x00b",
          b"a\nb", b"x" * 3, b"100-continue", "text/html", b"0123456789012345678901",
          b"\x01cookie\x7f", b"a  b", b"\xe9t\xe9", b",,a,, b ,", b"1" * 20]
case("headers", [[b"Host", b"example.org"], [b"Connection", b"keep-alive"]], False)
case("headers", [("Host", "example.org"), ("Content-Length", "0")], False)
case("headers", [[b"Content-Length", b"1"], [b"Content-Length", b"1"]], False)
case("headers", [[b"Content-Length", b"1"], [b"Content-Length", b"2"]], False)
case("headers", [[b"Transfer-Encoding", b"chunked"], [b"Transfer-Encoding", b"chunked"]], False)
case("headers", [[b"Transfer-Encoding", b"gzip"]], False)
case("headers", [[b"foo", b"bar\x00"]], False)
case("headers", [[b"foo ", b"bar"]], False)
case("headers", [["Host", "café"]], False)
for _ in range(300):
    n = rng.randint(0, 4)
    items = [[rng.choice(NAMES), rng.choice(VALUES)] for _ in range(n)]
    case("headers", items, False)
for _ in range(60):
    n = rng.randint(0, 3)
    items = [[rng.choice([b"host", b"content-length", b"connection", b"x"]), rng.choice([b"1", b"close", b"a, b"])] for _ in range(n)]
    case("headers", items, True)
for _ in range(80):
    n = rng.randint(0, 4)
    items = [[rng.choice([b"Connection", b"connection", b"X-A", b"Content-Length"]),
              rng.choice([b"close", b"keep-alive", b"a, b", b"Upgrade", b"5"])] for _ in range(n)]
    case("comma", items, rng.choice([b"connection", b"content-length", b"x-a"]),
         rng.choice([[], [b"close"], [b"a", b"b"]]))

# --- writers --------------------------------------------------------------------------------
CHUNKS = [b"", b"a", b"hello", b"x" * 17, b"\r\n", b"0" * 255, bytearray(b"ba")]
TRAILERS = [[], [[b"Etag", b"1"]], [("X", "y"), ("Z", "w")], [[b"bad name", b"v"]]]
for _ in range(80):
    case("chunked_write", [rng.choice(CHUNKS) for _ in range(rng.randint(0, 4))], rng.choice(TRAILERS))
for _ in range(60):
    chunks = [rng.choice(CHUNKS) for _ in range(rng.randint(0, 3))]
    total = sum(len(c) for c in chunks)
    case("length_write", rng.choice([total, total + 1, max(total - 1, 0), 0]), chunks, rng.choice(TRAILERS[:2]))
for status in [100, 101, 200, 204, 404, 999, 1000, 42]:
    for reason in [b"", b"OK", "Not Found"]:
        case("response_write", status, [[b"Content-Length", b"0"], [b"Host", b"h"]], reason,
             rng.choice([b"1.1", b"1.0", "1.1"]))

# --- readers --------------------------------------------------------------------------------
def splits(data, k):
    """`data` cut into pieces at k random places."""
    cuts = sorted(rng.sample(range(1, len(data)), min(k, max(len(data) - 1, 0)))) if len(data) > 1 else []
    out, prev = [], 0
    for c in cuts + [len(data)]:
        out.append(data[prev:c])
        prev = c
    return out


CHUNKED = [
    b"5\r\nhello\r\n0\r\n\r\n",
    b"5;ext=1\r\nhello\r\n0\r\nEtag: x\r\n\r\n",
    b"a\r\n0123456789\r\n3 \r\nabc\r\n0\r\n\r\n",
    b"0\r\n\r\n",
    b"5\r\nhello\r\nZZ\r\n",
    b"5\r\nhelloXX0\r\n\r\n",
    b"1\r\nx\r\n0\r\n Folded: x\r\n\r\n",
    b"10000000000000000000000\r\n",
    b"F\r\n" + b"y" * 15 + b"\r\n0\r\n\r\n",
    b"2\r\nab\r\n0\r\nX: 1\r\n  continued\r\n\r\n",
]
for data in CHUNKED:
    case("chunked_read", [data])
    case("chunked_read", [data[i:i + 1] for i in range(len(data))])
    for _ in range(4):
        case("chunked_read", splits(data, rng.randint(1, 5)))
for length in [0, 3, 5, 10]:
    for data in [b"hello", b"", b"0123456789abc"]:
        case("length_read", length, splits(data, 2) if data else [data])
REQUESTS = [
    b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n",
    b"GET /a?b=c HTTP/1.0\r\n\r\n",
    b"POST /x HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\nConnection: close\r\n\r\n",
    b"GET / HTTP/1.1\r\nHost: a\r\nX-Folded: one\r\n two\r\n\r\n",
    b"GET / HTTP/1.1\nHost: a\n\n",
    b"\r\nGET / HTTP/1.1\r\nHost: a\r\n\r\n",
    b"G\x00T / HTTP/1.1\r\n\r\n",
    b"GET / HTTP/1.1\r\n Host: a\r\n\r\n",
    b"GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n",
    b"GET / HTTP/1.1\r\n\r\n",
    b"GET /  HTTP/1.1\r\nHost: a\r\n\r\n",
    b"\x01garbage",
    b"GET / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n",
    b"GET / HTTP/1.1\r\nHost: a\r\nContent-Length: 1, 2\r\n\r\n",
]
for data in REQUESTS:
    case("request_read", [data])
    for _ in range(3):
        case("request_read", splits(data, rng.randint(1, 6)))
RESPONSES = [
    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
    b"HTTP/1.1 101 Switching\r\nUpgrade: x\r\n\r\n",
    b"HTTP/1.0 404\r\n\r\n",
    b"HTTP/1.1 999 Weird \t reason\r\n\r\n",
    b"HTTP/1.1 20 OK\r\n\r\n",
    b"HTTP/2 200 OK\r\n\r\n",
    b"HTTP/1.1 200 OK\r\nX: \xff\xfe\r\n\r\n",
]
for data in RESPONSES:
    case("response_read", [data])
    case("response_read", splits(data, 3))

# --- the state machine ----------------------------------------------------------------------
OPS = [
    ["event", "CLIENT", "Request", None], ["event", "CLIENT", "Data", None],
    ["event", "CLIENT", "EndOfMessage", None], ["event", "SERVER", "Response", None],
    ["event", "SERVER", "Data", None], ["event", "SERVER", "EndOfMessage", None],
    ["event", "CLIENT", "ConnectionClosed", None], ["event", "SERVER", "ConnectionClosed", None],
    ["event", "SERVER", "Response", "_SWITCH_CONNECT"],
    ["event", "SERVER", "Response", "_SWITCH_UPGRADE"],
    ["error", "CLIENT"], ["error", "SERVER"], ["keep_alive_disabled"],
    ["switch_proposal", "_SWITCH_UPGRADE"], ["switch_proposal", "_SWITCH_CONNECT"],
    ["next_cycle"],
]
HAPPY = [OPS[0], OPS[2], OPS[3], OPS[5], OPS[15], OPS[0], OPS[1], OPS[2], OPS[3], OPS[4], OPS[5]]
case("state", HAPPY)
case("state", [OPS[13], OPS[0], OPS[2], OPS[9]])
case("state", [OPS[14], OPS[0], OPS[2], OPS[8], OPS[5]])
for _ in range(150):
    case("state", [rng.choice(OPS) for _ in range(rng.randint(1, 10))])

# --- whole server connections ---------------------------------------------------------------
SERVER_INPUTS = [
    b"GET / HTTP/1.1\r\nHost: a\r\n\r\n",
    b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 3\r\n\r\nabc",
    b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
    b"GET / HTTP/1.0\r\n\r\n",
    b"GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n",
    b"GET / HTTP/1.1\r\nHost: a\r\n\r\nGET /2 HTTP/1.1\r\nHost: a\r\n\r\n",
    b"GET / HTTP/1.1\r\n\r\n",
    b"GET / HTTP/1.1\r\nHost: a\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\nhi",
    b"BAD\r\n\r\n",
]
for data in SERVER_INPUTS:
    for hs in [[], [[b"Content-Length", b"2"]], [[b"Transfer-Encoding", b"chunked"]]]:
        body = b"ok" if hs and hs[0][0] == b"Content-Length" else rng.choice([b"", b"ok"])
        case("server", [data], hs, body)
        case("server", splits(data, 4), hs, body)


def run(fn, args):
    CALLS.clear()
    result = getattr(h11conform, fn)(*args)
    return {"fn": fn, "args": enc(args), "result": enc(result), "re": list(CALLS)}


with open(sys.argv[2], "w") as out:
    for fn, args in cases:
        out.write(json.dumps(run(fn, args), ensure_ascii=True) + "\n")
print(f"recorded {len(cases)} cases", file=sys.stderr)
_ = itertools
