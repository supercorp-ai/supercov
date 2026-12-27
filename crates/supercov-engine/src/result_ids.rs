//! Each obligation's id once per archive.
//!
//! A test's record names every obligation it reached, by an id of forty-odd
//! characters. On an 850-test suite that was 1.7 million names of 8,400 ids:
//! nearly all of the archive, and most of the time spent serializing,
//! compressing, hashing and inflating it. An archive whose results name their
//! ids over and over holds the ids once, in [`RESULT_IDS_ENTRY`], and a
//! record holds a reference where it would hold an id.
//!
//! A reference is [`REFERENCE`] -- a byte no JSON holds -- and how far the
//! id's place is from the one before it in the record, as a zigzag LEB128
//! number: a record's hits are in order, as the ids are, so most are one
//! byte. The reader puts the ids back as it reads each record, byte for byte
//! what an archive without the table holds, so nothing else sees them.

use std::{
    cell::Cell,
    io::{self, Write},
    sync::Arc,
};

use serde::{Serialize, Serializer};
use serde_json::ser::{CharEscape, Formatter};

use crate::{
    coverage_analysis::McdcVector,
    coverage_report::{
        CoverageManifest, DecisionSnapshot, RawTestResult, RuntimeSnapshot, ServerRecord,
        TestResultRecord,
    },
    hits::Hits,
    interned::FastMap,
};

/// The archive entry that holds the ids: before every result in path order.
pub(crate) const RESULT_IDS_ENTRY: &str = "result-ids.json";

const REFERENCE: u8 = 1;

/// The ids are written once where the results name each this many times, on
/// average: below it the table costs about what it saves.
const REPEATS: usize = 8;

/// The ids `results` name over and over, in order, or none where they do not.
pub(crate) fn repeated<'a>(
    manifest: &'a CoverageManifest,
    results: &[RawTestResult],
) -> Option<Vec<&'a str>> {
    let mut ids = manifest
        .points
        .iter()
        .map(|point| point.id.as_str())
        .chain(manifest.decisions.iter().map(|item| item.id.as_str()))
        .chain(
            manifest
                .branches
                .iter()
                .flat_map(|branch| &branch.alternatives)
                .map(|alternative| alternative.id.as_str()),
        )
        .collect::<Vec<_>>();
    ids.sort_unstable();
    ids.dedup();
    let named = results
        .iter()
        .flat_map(|result| result.runtime.iter().chain(&result.browser))
        .map(|snapshot| snapshot.hits.len() + snapshot.events.len())
        .sum::<usize>();
    (!ids.is_empty() && named >= ids.len() * REPEATS).then_some(ids)
}

/// Writes records with a reference for each id of the table.
pub(crate) struct Packer<'a> {
    places: FastMap<&'a str, i64>,
    listed: Option<Listed<'a>>,
}

/// The list the results' hits are places in.
struct Listed<'a> {
    names: &'a Arc<[String]>,
    /// Each name's place in the table: none where it has none, or is written
    /// with an escape, which a reference to it would leave out.
    places: Vec<Option<i64>>,
}

impl<'a> Packer<'a> {
    pub(crate) fn new(ids: &[&'a str], results: &'a [RawTestResult]) -> Self {
        let places = ids.iter().copied().zip(0..).collect::<FastMap<_, _>>();
        // A frontend's results share one list.
        let listed = results
            .iter()
            .flat_map(|result| &result.runtime)
            .find_map(|snapshot| snapshot.hits.names())
            .map(|names| {
                let escaped = |byte| matches!(byte, b'"' | b'\\' | 0..0x20);
                let of = |name: &String| {
                    let place = places.get(name.as_str()).copied();
                    place.filter(|_| !name.bytes().any(escaped))
                };
                Listed {
                    names,
                    places: names.iter().map(of).collect(),
                }
            });
        Self { places, listed }
    }

    pub(crate) fn pack_result(&self, result: &RawTestResult) -> Vec<u8> {
        let previous = Cell::new(0);
        self.pack(&packed(result, self, &previous), &previous)
    }

    /// `record`, whose first reference is from the place in `previous`.
    fn pack(&self, record: &impl Serialize, previous: &Cell<i64>) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(1024);
        self.pack_into(&mut bytes, record, previous);
        bytes
    }

    fn pack_into(&self, bytes: &mut Vec<u8>, record: &impl Serialize, previous: &Cell<i64>) {
        let formatter = References {
            places: &self.places,
            previous,
            at_start: false,
            held: None,
        };
        record
            .serialize(&mut serde_json::Serializer::with_formatter(
                bytes, formatter,
            ))
            .expect("plain data serializes");
    }
}

/// `result` as it is, except that hits known by their place are written by it.
fn packed<'a>(
    result: &'a RawTestResult,
    packer: &'a Packer<'a>,
    previous: &'a Cell<i64>,
) -> TestResultRecord<PackedSnapshot<'a>, PackedSnapshot<'a>, &'a [ServerRecord]> {
    let snapshots = |snapshots: &'a [RuntimeSnapshot]| {
        let packed = |snapshot| PackedSnapshot {
            snapshot,
            packer,
            previous,
        };
        snapshots.iter().map(packed).collect()
    };
    TestResultRecord {
        test_id: result.test_id.clone(),
        scope: result.scope.clone(),
        test: result.test.clone(),
        test_file: result.test_file.clone(),
        title: result.title.clone(),
        retry: result.retry,
        status: result.status.clone(),
        expected_status: result.expected_status.clone(),
        flaky: result.flaky,
        provenance: result.provenance.clone(),
        role: result.role.clone(),
        attribution: result.attribution.clone(),
        phases: result.phases.clone(),
        runtime: snapshots(&result.runtime),
        browser: snapshots(&result.browser),
        server: &result.server,
        span: result.span,
        duration_ms: result.duration_ms,
    }
}

/// A [`RuntimeSnapshot`], written byte for byte as it writes itself. A suite's
/// records are mostly their hits and their decisions' values: written one by
/// one through a serializer they were a third of the time after the tests.
struct PackedSnapshot<'a> {
    snapshot: &'a RuntimeSnapshot,
    packer: &'a Packer<'a>,
    /// The place the record's last reference was to.
    previous: &'a Cell<i64>,
}

impl PackedSnapshot<'_> {
    fn bytes(&self) -> Vec<u8> {
        // All of it, here and below: a field added there is to be written here.
        let RuntimeSnapshot {
            decisions,
            hits,
            events,
            logicals,
            comparisons,
            phase_id,
        } = self.snapshot;
        let mut bytes = Vec::with_capacity(128 + decisions.len() * 128 + hits.len() * 6);
        bytes.extend_from_slice(b"{\"decisions\":");
        list(&mut bytes, decisions, |bytes, decision| {
            let DecisionSnapshot { id, vectors } = decision;
            bytes.extend_from_slice(b"{\"id\":");
            self.value(bytes, id);
            bytes.extend_from_slice(b",\"vectors\":");
            list(bytes, vectors, |bytes, vector| {
                let McdcVector { values, outcome } = vector;
                bytes.extend_from_slice(b"{\"values\":");
                list(bytes, values, |bytes, value| {
                    bytes.extend_from_slice(value.map_or(b"null", truth));
                });
                bytes.extend_from_slice(b",\"outcome\":");
                bytes.extend_from_slice(truth(*outcome));
                bytes.push(b'}');
            });
            bytes.push(b'}');
        });
        bytes.extend_from_slice(b",\"hits\":");
        self.hits(&mut bytes, hits);
        bytes.extend_from_slice(b",\"events\":");
        self.value(&mut bytes, events);
        if !logicals.is_empty() {
            bytes.extend_from_slice(b",\"logicals\":");
            self.value(&mut bytes, logicals);
        }
        if !comparisons.is_empty() {
            bytes.extend_from_slice(b",\"comparisons\":");
            self.value(&mut bytes, comparisons);
        }
        if let Some(phase_id) = phase_id {
            bytes.extend_from_slice(b",\"phaseId\":");
            self.value(&mut bytes, phase_id);
        }
        bytes.push(b'}');
        bytes
    }

    fn value(&self, bytes: &mut Vec<u8>, value: &impl Serialize) {
        self.packer.pack_into(bytes, value, self.previous);
    }

    /// Each hit by its place in the table, or by its name where it has none.
    fn hits(&self, bytes: &mut Vec<u8>, hits: &Hits) {
        let listed = self.packer.listed.as_ref();
        let placed = listed.and_then(|listed| Some((listed, hits.places_in(listed.names)?)));
        let Some((Listed { names, places }, hits)) = placed else {
            return self.value(bytes, hits);
        };
        list(bytes, hits, |bytes, hit| {
            let hit = *hit as usize;
            match places[hit] {
                Some(place) => {
                    bytes.push(b'"');
                    refer(bytes, self.previous, place);
                    bytes.push(b'"');
                }
                None => self.value(bytes, &names[hit]),
            }
        });
    }
}

impl Serialize for PackedSnapshot<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.bytes())
    }
}

fn truth(value: bool) -> &'static [u8] {
    if value { b"true" } else { b"false" }
}

fn list<T>(bytes: &mut Vec<u8>, items: &[T], mut write: impl FnMut(&mut Vec<u8>, &T)) {
    bytes.push(b'[');
    items.iter().enumerate().for_each(|(index, item)| {
        if index > 0 {
            bytes.push(b',');
        }
        write(bytes, item);
    });
    bytes.push(b']');
}

/// A reference to `place`, from the one before it.
fn refer(bytes: &mut Vec<u8>, previous: &Cell<i64>, place: i64) {
    let distance = place - previous.replace(place);
    bytes.push(REFERENCE);
    // Zigzag: the sign in the lowest bit, so a step back is short too.
    let mut number = ((distance << 1) ^ (distance >> 63)) as u64;
    while number > 0x7f {
        bytes.push(number as u8 | 0x80);
        number >>= 7;
    }
    bytes.push(number as u8);
}

/// Compact JSON, except that a string that is an id is a reference to it, and
/// that bytes, which no record holds, are JSON already.
struct References<'p, 'a> {
    places: &'p FastMap<&'a str, i64>,
    previous: &'p Cell<i64>,
    at_start: bool,
    /// An id that began the string, and is all of it unless more follows.
    held: Option<(&'a str, i64)>,
}

impl References<'_, '_> {
    /// The string goes on, so what began it was not an id.
    fn release<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.at_start = false;
        self.held
            .take()
            .map_or(Ok(()), |(id, _)| writer.write_all(id.as_bytes()))
    }
}

impl Formatter for References<'_, '_> {
    fn begin_string<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.at_start = true;
        writer.write_all(b"\"")
    }

    fn write_string_fragment<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        if self.at_start {
            self.at_start = false;
            if let Some((id, place)) = self.places.get_key_value(fragment) {
                self.held = Some((id, *place));
                return Ok(());
            }
        }
        writer.write_all(fragment.as_bytes())
    }

    fn write_char_escape<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        escape: CharEscape,
    ) -> io::Result<()> {
        self.release(writer)?;
        serde_json::ser::CompactFormatter.write_char_escape(writer, escape)
    }

    fn end_string<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        if let Some((_, place)) = self.held.take() {
            let mut reference = Vec::with_capacity(11);
            refer(&mut reference, self.previous, place);
            writer.write_all(&reference)?;
        }
        writer.write_all(b"\"")
    }

    fn write_byte_array<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        value: &[u8],
    ) -> io::Result<()> {
        writer.write_all(value)
    }
}

/// The ids an archive's records refer to.
pub(crate) struct Ids(Vec<String>);

impl Ids {
    pub(crate) fn read(contents: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(contents).map(Self)
    }

    /// `record` with its ids put back, or none where a reference is not to
    /// one of them.
    pub(crate) fn unpack(&self, record: &[u8]) -> Option<Vec<u8>> {
        let mut bytes = Vec::with_capacity(record.len() * 4);
        let mut pieces = record;
        let mut place = 0_i64;
        while let Some(at) = memchr::memchr(REFERENCE, pieces) {
            bytes.extend_from_slice(&pieces[..at]);
            let mut number = 0_u64;
            let mut length = 0;
            let encoded = &pieces[at + 1..];
            loop {
                let byte = *encoded.get(length).filter(|_| length < 9)?;
                number |= u64::from(byte & 0x7f) << (7 * length);
                length += 1;
                if byte < 0x80 {
                    break;
                }
            }
            // From a place in the table, by nine bytes' 63 bits at most: no
            // overflow.
            place += (number >> 1) as i64 ^ -((number & 1) as i64);
            let id = self.0.get(usize::try_from(place).ok()?)?;
            bytes.extend_from_slice(id.as_bytes());
            pieces = &encoded[length..];
        }
        bytes.extend_from_slice(pieces);
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coverage_report::{ComparisonSnapshot, LogicalSnapshot, RuntimeEvent};

    fn unpacked(ids: &[&str], record: &[u8]) -> Option<String> {
        let ids = Ids::read(&serde_json::to_vec(ids).unwrap()).unwrap();
        ids.unpack(record)
            .map(|bytes| String::from_utf8(bytes).unwrap())
    }

    /// Ids far enough apart for references of one byte and of two, forwards
    /// and back; strings that only begin with an id, or hold one after an
    /// escape; keys, numbers and empty strings.
    #[test]
    fn a_record_reads_back_as_it_was() {
        let names = (0..400)
            .map(|index| format!("point:{index:04}"))
            .collect::<Vec<_>>();
        let ids = names.iter().map(String::as_str).collect::<Vec<_>>();
        let record = serde_json::json!({
            "hits": ["point:0000", "point:0001", "point:0399", "point:0002"],
            "point:0007": {"id": "point:0399", "n": -3.5, "none": null},
            "other": ["", "point", "point:0001\n", "\"point:0001", "point:0001\"point:0002", "é\u{1}"],
        });
        let packed = Packer::new(&ids, &[]).pack(&record, &Cell::new(0));
        assert!(packed.len() < 160, "{}", packed.len());
        assert_eq!(
            unpacked(&ids, &packed).unwrap(),
            serde_json::to_string(&record).unwrap()
        );
        let plain = br#"{"hits":["elsewhere"]}"#;
        assert_eq!(unpacked(&ids, plain).unwrap().as_bytes(), plain);
    }

    /// Hits known by place are written as the same hits by name are: those of
    /// the shared list, of another list, and of one that has names the table has
    /// not, or that are written with an escape; and everything else of a result beside them.
    #[test]
    fn hits_by_place_are_written_as_by_name() {
        let ids = ["a", "b", "c", "c \"x\"", "c\\", "c\n", "d"];
        let names: Arc<[String]> = [
            "b",
            "c",
            "c \"x\"",
            "c\\",
            "c\n",
            "elsewhere",
            "\u{7f}\u{e9}",
            "d",
        ]
        .map(String::from)
        .into();
        let other: Arc<[String]> = ["a".to_owned()].into();
        let snapshot = |hits: Hits| RuntimeSnapshot {
            decisions: vec![DecisionSnapshot {
                id: "d".into(),
                vectors: vec![
                    McdcVector {
                        values: vec![Some(true), None],
                        outcome: true,
                    },
                    McdcVector {
                        values: vec![Some(false)],
                        outcome: false,
                    },
                ],
            }],
            hits,
            events: vec![RuntimeEvent {
                event_type: "hit".into(),
                id: "a".into(),
                vector: None,
                timestamp_ms: 3,
                phase_id: Some("p".into()),
                environment: "server".into(),
            }],
            logicals: vec![LogicalSnapshot {
                id: "c".into(),
                vectors: Vec::new(),
            }],
            comparisons: vec![ComparisonSnapshot {
                id: "site".into(),
                outcomes: vec!["lt".into()],
            }],
            phase_id: Some("p".into()),
        };
        let result = |name: &str, runtime: Vec<RuntimeSnapshot>| RawTestResult {
            browser: runtime.clone(),
            runtime,
            ..serde_json::from_value(serde_json::json!({
                "test": name, "status": "passed", "role": "test", "durationMs": 4,
                "provenance": {"runner": "r", "kind": "unit", "source": "s"},
            }))
            .unwrap()
        };
        let results = [
            result(
                "all",
                vec![
                    snapshot(Hits::at(&names, vec![0, 1, 7])),
                    snapshot(Hits::at(&other, vec![0])),
                    snapshot(vec!["a".to_owned()].into()),
                    snapshot(Hits::at(&names, (0..8).collect())),
                    RuntimeSnapshot::default(),
                ],
            ),
            result("none", Vec::new()),
        ];
        let packer = Packer::new(&ids, &results);
        assert!(packer.listed.is_some());
        for result in &results {
            let packed = packer.pack_result(result);
            assert_eq!(packed, Packer::new(&ids, &[]).pack(result, &Cell::new(0)));
            assert_eq!(
                unpacked(&ids, &packed).unwrap(),
                serde_json::to_string(result).unwrap()
            );
        }
    }

    /// Takes `room` bytes, then fails.
    struct Full {
        room: usize,
    }

    impl Write for Full {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.room = self
                .room
                .checked_sub(bytes.len())
                .ok_or(io::ErrorKind::StorageFull)?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_writer_that_fails_anywhere_fails_the_record() {
        let ids = ["a", "b"];
        let packer = Packer::new(&ids, &[]);
        let record = ["b", "a\n", "c"];
        let write = |room| {
            let mut writer = Full { room };
            let formatter = References {
                places: &packer.places,
                previous: &Cell::new(0),
                at_start: false,
                held: None,
            };
            record
                .serialize(&mut serde_json::Serializer::with_formatter(
                    &mut writer,
                    formatter,
                ))
                .and_then(|()| writer.flush().map_err(serde_json::Error::io))
        };
        let length = packer.pack(&record, &Cell::new(0)).len();
        assert!((0..length).all(|room| write(room).is_err()));
        assert!(write(length).is_ok());
    }

    #[test]
    fn a_reference_to_no_id_is_refused() {
        let ids = ["a", "b"];
        assert_eq!(unpacked(&ids, b"\"\x01\x02\"").unwrap(), "\"b\"");
        for damaged in [
            // Past the table, before it, cut short, and endless.
            &b"\"\x01\x04\""[..],
            b"\"\x01\x01\"",
            b"\"\x01\x02\"\x01\xff\xff\xff\xff\xff\xff\xff\xff\x7f\"",
            b"\"\x01\x02\"\x01\xfe\xff\xff\xff\xff\xff\xff\xff\x7f\"",
            b"\"\x01",
            b"\"\x01\x80",
            b"\"\x01\x80\x80\x80\x80\x80\x80\x80\x80\x80\x80\x01\"",
        ] {
            assert_eq!(unpacked(&ids, damaged), None, "{damaged:?}");
        }
        assert!(Ids::read(b"{}").is_err());
    }
}
