"""Place independent markers on the 33 disputed Vapor lines for one plain run."""
from pathlib import Path
import json
import sys
import subprocess

source = Path(sys.argv[1])
spec = json.loads(Path(__file__).with_name("projects.json").read_text())["vapor"]
assert subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=source, text=True).strip() == spec["commit"]
sites = [
  [
    "Sources/Vapor/Application+State.swift",
    22
  ],
  [
    "Sources/Vapor/Application+State.swift",
    23
  ],
  [
    "Sources/Vapor/Application+State.swift",
    26
  ],
  [
    "Sources/Vapor/Application+State.swift",
    28
  ],
  [
    "Sources/Vapor/Application.swift",
    291
  ],
  [
    "Sources/Vapor/Application.swift",
    292
  ],
  [
    "Sources/Vapor/Application.swift",
    307
  ],
  [
    "Sources/Vapor/Error/AbortError.swift",
    75
  ],
  [
    "Sources/Vapor/HTTP/Headers/HTTPFields+ContentRange.swift",
    242
  ],
  [
    "Sources/Vapor/HTTP/Server/SocketAddress+NIOHTTPServer.swift",
    12
  ],
  [
    "Sources/Vapor/HTTP/SocketAddress.swift",
    86
  ],
  [
    "Sources/Vapor/HTTP/SocketAddress.swift",
    94
  ],
  [
    "Sources/Vapor/HTTP/SocketAddress.swift",
    110
  ],
  [
    "Sources/Vapor/HTTP/SocketAddress.swift",
    111
  ],
  [
    "Sources/Vapor/Middleware/CORSMiddleware.swift",
    44
  ],
  [
    "Sources/Vapor/Middleware/ErrorMiddleware.swift",
    64
  ],
  [
    "Sources/Vapor/Middleware/RequestDecompressionMiddleware.swift",
    42
  ],
  [
    "Sources/Vapor/Request/Request+Body.swift",
    42
  ],
  [
    "Sources/Vapor/Request/Request+Body.swift",
    43
  ],
  [
    "Sources/Vapor/Response/Response+Body.swift",
    163
  ],
  [
    "Sources/Vapor/Response/Response+Body.swift",
    165
  ],
  [
    "Sources/Vapor/Response/Response+Body.swift",
    180
  ],
  [
    "Sources/Vapor/URLEncodedForm/URLEncodedFormDecoder.swift",
    155
  ],
  [
    "Sources/Vapor/URLEncodedForm/URLQueryFragmentConvertible.swift",
    87
  ],
  [
    "Sources/Vapor/Utilities/Base32.swift",
    73
  ],
  [
    "Sources/Vapor/Utilities/Base64.swift",
    46
  ],
  [
    "Sources/Vapor/Utilities/Base64.swift",
    98
  ],
  [
    "Sources/Vapor/Utilities/BaseN.swift",
    195
  ],
  [
    "Sources/Vapor/Utilities/BasicCodingKey.swift",
    16
  ],
  [
    "Sources/Vapor/Utilities/BasicCodingKey.swift",
    24
  ],
  [
    "Sources/Vapor/Utilities/BasicCodingKey.swift",
    58
  ],
  [
    "Sources/Vapor/Utilities/BasicCodingKey.swift",
    68
  ],
  [
    "Sources/Vapor/Utilities/ByteCount.swift",
    70
  ]
]
edits = {}
for n, (path, number) in enumerate(sites):
    file = source / path
    lines = edits.setdefault(file, file.read_text().splitlines())
    idx = number - 1
    line = lines[idx]
    marker = f"__checkVisit({n}); "
    if n in (0, 4):
        lines[idx] += " " + marker
    elif n == 1:
        lines[idx] = marker + "return " + line.strip()
    elif n in (2, 3, 7, 10, 11, 12, 13, 16, 28, 29, 30, 31):
        label, expr = line.split(": ", 1)
        lines[idx] = f"{label}: __checkValue({n}, {expr})"
    elif n in (5, 6, 9, 32):
        lines[idx] = marker + line
    elif n in (15, 22):
        lines[idx] = line.replace("{ $1 }", "{ "+marker+"return $1 }").replace(".map { ", ".map { "+marker+"return ")
        assert marker in lines[idx]
    else:
        assert ": " in line
        lines[idx] = line.replace(": ", ": "+marker, 1)
    print(n, path, number)
# A control just before the deinit switch, including the normal path.
app = edits[source / "Sources/Vapor/Application.swift"]
assert app[301].strip().startswith("Logger.current.trace")
app[301] = "__checkVisit(99); " + app[301]
for p, lines in edits.items():
    p.write_text(chr(10).join(lines) + chr(10))
(source / "Sources/Vapor/CheckVisits.swift").write_text(r"""
import Glibc

@usableFromInline
internal func __checkVisit(_ n: Int) {
    let fd = Glibc.open("/tmp/visits/\(n)", O_WRONLY | O_CREAT, mode_t(0o600))
    if fd >= 0 { _ = Glibc.close(fd) }
}

@usableFromInline
internal func __checkValue<T>(_ n: Int, _ value: T) -> T {
    __checkVisit(n)
    return value
}
""")
