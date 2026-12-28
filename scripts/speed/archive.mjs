// A run's evidence.raw.gz as its entries, each `{ path, bytes }`: the magic,
// then for each entry a 4-byte length, a JSON header naming `path` and
// `bytes`, and the bytes (contracts/v1/evidence-archive.md).
import { readFileSync } from 'node:fs';
import { gunzipSync } from 'node:zlib';

// Bytes no JSON holds: a record's reference to an id of `result-ids.json`, its
// list of hits, and its list of decisions.
const [REFERENCE, HITS, DECISIONS] = [1, 2, 3];
const CONDITION = { '00': null, '01': false, '10': true };

// `record` as it was before it was packed. An id is how far its place is from
// the last one's, a zigzag LEB128 number.
export function withIds(record, ids) {
  const pieces = [];
  let place = 0;
  let at = 0;
  const number = () => {
    let sum = 0n;
    for (let shift = 0n; ; shift += 7n) {
      const byte = record[at++];
      sum |= BigInt(byte & 0x7f) << shift;
      if (byte < 0x80) return sum;
    }
  };
  const id = () => {
    const step = Number(number());
    place += step % 2 ? -(step + 1) / 2 : step / 2;
    if (!ids[place]) throw new Error(`a record refers to id ${place} of ${ids.length}`);
    return ids[place];
  };
  const list = (item) => Array.from({ length: Number(number()) }, item);
  const evaluation = () => {
    const bits = number().toString(2);
    const values = bits.slice(1, -1).match(/../g) ?? [];
    return { values: values.map((bits) => CONDITION[bits]), outcome: bits.endsWith('1') };
  };
  let from = 0;
  while (at < record.length) {
    const code = record[at];
    if (code < REFERENCE || code > DECISIONS) {
      at += 1;
      continue;
    }
    pieces.push(record.subarray(from, at));
    at += 1;
    if (code === REFERENCE) pieces.push(id());
    else if (code === HITS) pieces.push(Buffer.from(JSON.stringify(list(() => id().toString()))));
    else {
      const decisions = list(() => ({ id: id().toString(), vectors: list(evaluation) }));
      pieces.push(Buffer.from(JSON.stringify(decisions)));
    }
    from = at;
  }
  pieces.push(record.subarray(from));
  return Buffer.concat(pieces);
}

export function readArchive(file) {
  const data = gunzipSync(readFileSync(file));
  const entries = [];
  let ids;
  for (let at = data.indexOf(10) + 1; at < data.length;) {
    const length = data.readUInt32BE(at);
    at += 4;
    const { path, bytes } = JSON.parse(data.subarray(at, at + length).toString());
    at += length;
    const contents = data.subarray(at, at + bytes);
    at += bytes;
    if (path === 'result-ids.json') ids = JSON.parse(contents.toString()).map((id) => Buffer.from(id));
    else entries.push({ path, bytes: ids && path.startsWith('results/') ? withIds(contents, ids) : contents });
  }
  return entries;
}
