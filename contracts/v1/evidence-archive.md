# Evidence archive contract v1

The immutable published evidence artifact is `evidence.raw.gz`. Its evidence
schema version is `3`; this is independent of the encompassing contract
version.

After gzip decompression the byte stream is:

1. ASCII magic `SUPERCOV-EVIDENCE-3\n`.
2. Zero or more entries sorted by archive path using Unicode code-point order.
3. For each entry:
   - a four-byte unsigned big-endian header length;
   - a UTF-8 JSON header followed by `\n`, exactly
     `{"path":<string>,"bytes":<non-negative integer>}\n`;
   - exactly `bytes` uninterpreted payload bytes.

Archive paths use `/`, are unique, non-empty, relative, and sorted by Unicode
code-point order. Empty, `.`, and `..` segments, trailing separators,
backslashes, NULs, absolute paths, duplicate paths, and unsorted paths are
invalid. Headers must have the exact key order and compact JSON encoding shown
above, with no unknown keys or whitespace variation. Truncated
headers/payloads, invalid byte lengths, invalid UTF-8 header data, invalid
magic, another gzip member, trailing compressed bytes, and trailing non-entry
data are fatal corruption. Readers must reject the whole archive rather than
partially trust it or call its measurement complete. Payloads remain arbitrary
bytes; only individual evidence namespaces may impose UTF-8/JSON requirements.

Required namespaces:

- exactly one `manifest.json`: the complete structural denominator.
- runner evidence at its transport-relative paths.
- `server/attempts/*.jsonl`: attributed server evidence.
- `server/background/*.jsonl`: aggregate/unattributed evidence.
- at most one `result-ids.json`: a JSON array of the ids that the
  `results/*/mcdc.json` entries refer to. In those entries a string that is
  one of the ids is the byte `0x01`, then the id's place in the array less the
  place of the entry's previous reference (0 before the first), zigzag-encoded
  as a LEB128 number of up to nine bytes. A reader puts the ids back before it
  parses the entry. A reference to no place in the array is fatal corruption.
  A snapshot's list of hits, each of them one of the ids, is the byte `0x02`,
  how many there are, and each as it would be after `0x01`, without quotes or
  commas. Its list of decisions is `0x03`, how many there are, and for each its
  id the same way, how many evaluations it has, and each evaluation as one
  number: from the highest bit down a one, two bits for each condition (0 not
  evaluated, 1 false, 2 true), and the outcome. All are LEB128 numbers. A list
  with an id that is not in the array, or an evaluation of more than 30
  conditions, is JSON. A reader puts these lists back too, as compact JSON.
  Rust can write the data array of event runs as the byte `0x04` and an
  event count. Each event starts with twice its zigzag-encoded reference.
  An even number means the sequence advanced by one in the same phase
  (initially 0). An odd number adds one to the code and is followed by the
  zigzag-encoded sequence change and the phase index. Each event expands to
  `[sequence change, phase index, 1, reference]` in the flat array. These
  numbers use the same LEB128 encoding and leave the id position unchanged.
  Without this entry the records hold their ids as written.

JSONL preserves one JSON object per line and a final newline. File names are
transport only and do not establish attribution; record scope does. Evidence
may be batched and deduplicated only when doing so cannot remove a distinct
coverage vector, phase, attempt, outcome, or confidence observation.

Writers publish the gzip file atomically. Ordering and gzip output must be
deterministic for identical logical inputs. Publication metadata records file
count, uncompressed bytes, compressed bytes, format, and evidence schema.
