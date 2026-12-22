// A run's evidence.raw.gz as its entries, each `{ path, bytes }`: the magic,
// then for each entry a 4-byte length, a JSON header naming `path` and
// `bytes`, and the bytes (contracts/v1/evidence-archive.md).
import { readFileSync } from 'node:fs';
import { gunzipSync } from 'node:zlib';

// A byte no JSON holds: a record's reference to an id of `result-ids.json`.
const REFERENCE = 1;

// `record` with its ids put back. A reference is how far its id's place is
// from the last one's, a zigzag LEB128 number.
export function withIds(record, ids) {
  const pieces = [];
  let from = 0;
  let place = 0;
  for (let at = record.indexOf(REFERENCE); at !== -1; at = record.indexOf(REFERENCE, from)) {
    pieces.push(record.subarray(from, at));
    let number = 0;
    let shift = 1;
    from = at + 1;
    let byte;
    do {
      byte = record[from++];
      number += (byte & 0x7f) * shift;
      shift *= 128;
    } while (byte > 0x7f);
    place += number % 2 ? -(number + 1) / 2 : number / 2;
    if (!ids[place]) throw new Error(`a record refers to id ${place} of ${ids.length}`);
    pieces.push(ids[place]);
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
