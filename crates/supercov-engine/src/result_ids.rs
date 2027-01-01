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
//! byte.
//!
//! What a record is mostly made of is written shorter still: a snapshot's
//! hits as [`HITS`], how many, and that number of steps from id to id; its
//! decisions as [`DECISIONS`], how many, and for each the step to its id, how
//! many evaluations it has, and each of them as one number. Written out, with
//! quotes and field names, they were two thirds of an archive's text.
//!
//! The reader puts all of it back as it reads each record, byte for byte what
//! an archive without the table holds, so nothing else sees it.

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
        CoverageManifest, DecisionSnapshot, RawTestResult, RuntimeSnapshot, TestResultRecord,
    },
    hits::Hits,
    interned::FastMap,
};

/// The archive entry that holds the ids: before every result in path order.
pub(crate) const RESULT_IDS_ENTRY: &str = "result-ids.json";

const REFERENCE: u8 = 1;
const HITS: u8 = 2;
const DECISIONS: u8 = 3;
const EVENTS: u8 = 4;

/// The most conditions an evaluation kept as a number has: two bits each,
/// beside its outcome and the bit that says where they begin, in what nine
/// bytes of a LEB128 number hold.
const NUMBERED_CONDITIONS: usize = 30;

/// The ids are written once where the results name each this many times, on
/// average: below it the table costs about what it saves.
const REPEATS: usize = 8;

/// The ids `results` name over and over, in order, or none where they do not.
pub(crate) fn repeated<'a>(
    manifest: &'a CoverageManifest,
    results: &[RawTestResult],
    compact_events: usize,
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
        // A decision names its id once, however many vectors it holds.
        .map(|snapshot| snapshot.hits.len() + snapshot.events.len() + snapshot.decisions.len())
        .sum::<usize>();
    // Native Rust attempts keep assertion events as references outside the
    // snapshots. They benefit from packing too, just like expanded events.
    (!ids.is_empty() && named + compact_events >= ids.len() * REPEATS).then_some(ids)
}

/// Most strings in a result are short JSON keys. Reject impossible id
/// lengths before looking them up. Lengths 64 apart share a bit and
/// still need the same exact lookup.
fn length_bit(text: &str) -> u64 {
    1_u64.wrapping_shl(text.len() as u32)
}

/// Writes records with a reference for each id of the table.
pub(crate) struct Packer<'a> {
    places: FastMap<&'a str, i64>,
    listed: Option<Listed<'a>>,
    lengths: u64,
}

/// The list the results' hits are places in.
struct Listed<'a> {
    names: &'a Arc<[String]>,
    /// Each name's place in the table, if it has one.
    places: Vec<Option<i64>>,
}

impl<'a> Packer<'a> {
    pub(crate) fn new(ids: &[&'a str], results: &'a [RawTestResult]) -> Self {
        // One written with an escape would be left out by a reference to it.
        let escaped = |byte| matches!(byte, b'"' | b'\\' | 0..0x20);
        let places = ids.iter().copied().zip(0..);
        let places = places
            .filter(|(id, _)| !id.bytes().any(escaped))
            .collect::<FastMap<_, _>>();
        // A frontend's results share one list.
        let listed = results
            .iter()
            .flat_map(|result| &result.runtime)
            .find_map(|snapshot| snapshot.hits.names())
            .map(|names| Listed {
                names,
                places: names
                    .iter()
                    .map(|name| places.get(name.as_str()).copied())
                    .collect(),
            });
        let lengths = places.keys().fold(0, |mask, id| mask | length_bit(id));
        Self {
            places,
            listed,
            lengths,
        }
    }

    pub(crate) fn pack_result(&self, result: &RawTestResult) -> Vec<u8> {
        let previous = Cell::new(0);
        self.pack(&packed(result, self, &previous), &previous)
    }

    /// `record`, whose first reference is from the place in `previous`.
    pub(crate) fn pack(&self, record: &impl Serialize, previous: &Cell<i64>) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(1024);
        self.pack_into(&mut bytes, record, previous);
        bytes
    }

    fn pack_into(&self, bytes: &mut Vec<u8>, record: &impl Serialize, previous: &Cell<i64>) {
        let formatter = References {
            places: &self.places,
            lengths: self.lengths,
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

    fn hits(&self, bytes: &mut Vec<u8>, hits: &Hits, previous: &Cell<i64>) {
        let places = &self.places;
        let listed = self.listed.as_ref();
        let placed = listed.and_then(|listed| Some((listed, hits.places_in(listed.names)?)));
        let step = |bytes: &mut _, place| {
            step(bytes, previous, place?);
            Some(())
        };
        let written = match placed {
            Some((listed, hits)) => {
                self.run(bytes, previous, HITS, hits.len(), hits, |bytes, hit| {
                    step(bytes, listed.places[*hit as usize])
                })
            }
            None => self.run(
                bytes,
                previous,
                HITS,
                hits.len(),
                hits.iter(),
                |bytes, hit| step(bytes, places.get(hit).copied()),
            ),
        };
        if written.is_none() {
            self.pack_into(bytes, hits, previous);
        }
    }

    /// Writes `items`, of which there are `count`, after `code`; nothing
    /// where one of them cannot be written so.
    fn run<T>(
        &self,
        bytes: &mut Vec<u8>,
        previous: &Cell<i64>,
        code: u8,
        count: usize,
        items: impl IntoIterator<Item = T>,
        mut write: impl FnMut(&mut Vec<u8>, T) -> Option<()>,
    ) -> Option<()> {
        let (start, before) = (bytes.len(), previous.get());
        bytes.push(code);
        number(bytes, count as u64);
        let written = items.into_iter().try_for_each(|item| write(bytes, item));
        if written.is_none() {
            bytes.truncate(start);
            previous.set(before);
        }
        written
    }
}

/// Rust records one reference per event, in observation order. Most
/// follow the previous event in the same phase. The others carry both
/// the actual sequence jump and the phase, including jumps backwards
/// when two threads reach assertions in a different order.
pub(crate) struct PackedEvents(Vec<u8>);

impl PackedEvents {
    pub(crate) fn new(count: usize) -> Self {
        let mut bytes = Vec::with_capacity(8 + 2 * count);
        bytes.push(EVENTS);
        number(&mut bytes, count as u64);
        Self(bytes)
    }

    pub(crate) fn push(&mut self, delta: i64, phase: i64, reference: i64, first: bool) {
        let explicit = first || delta != 1;
        number(&mut self.0, zigzag(reference) * 2 + u64::from(explicit));
        if explicit {
            number(&mut self.0, zigzag(delta));
            number(&mut self.0, phase as u64);
        }
    }
}

impl Serialize for PackedEvents {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

/// A record's hits, as the packer it is written with writes them.
pub(crate) struct PackedHits<'a> {
    pub(crate) hits: &'a Hits,
    pub(crate) packer: &'a Packer<'a>,
    /// What the record is packed with.
    pub(crate) previous: &'a Cell<i64>,
}

impl Serialize for PackedHits<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut bytes = Vec::with_capacity(16 + self.hits.len() * 2);
        self.packer.hits(&mut bytes, self.hits, self.previous);
        serializer.serialize_bytes(&bytes)
    }
}

/// `result` as it is, except that hits known by their place are written by it.
fn packed<'a>(
    result: &'a RawTestResult,
    packer: &'a Packer<'a>,
    previous: &'a Cell<i64>,
) -> impl Serialize {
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
        phases: &result.phases,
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
        let mut bytes = Vec::with_capacity(128 + decisions.len() * 6 + hits.len() * 2);
        bytes.extend_from_slice(b"{\"decisions\":");
        self.decisions(&mut bytes, decisions);
        bytes.extend_from_slice(b",\"hits\":");
        self.packer.hits(&mut bytes, hits, self.previous);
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

    fn decisions(&self, bytes: &mut Vec<u8>, decisions: &[DecisionSnapshot]) {
        let written = self.packer.run(
            bytes,
            self.previous,
            DECISIONS,
            decisions.len(),
            decisions,
            |bytes, DecisionSnapshot { id, vectors }| {
                step(bytes, self.previous, *self.packer.places.get(id.as_str())?);
                number(bytes, vectors.len() as u64);
                vectors.iter().try_for_each(|vector| {
                    number(bytes, numbered(vector)?);
                    Some(())
                })
            },
        );
        if written.is_none() {
            self.value(bytes, &decisions);
        }
    }
}

impl Serialize for PackedSnapshot<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.bytes())
    }
}

/// A reference to `place`, from the one before it.
fn refer(bytes: &mut Vec<u8>, previous: &Cell<i64>, place: i64) {
    bytes.push(REFERENCE);
    step(bytes, previous, place);
}

/// How far `place` is from the one before it.
fn step(bytes: &mut Vec<u8>, previous: &Cell<i64>, place: i64) {
    let distance = place - previous.replace(place);
    // Zigzag: the sign in the lowest bit, so a step back is short too.
    number(bytes, zigzag(distance));
}

fn zigzag(distance: i64) -> u64 {
    ((distance << 1) ^ (distance >> 63)) as u64
}

fn signed(number: u64) -> i64 {
    (number >> 1) as i64 ^ -((number & 1) as i64)
}

/// `number` as LEB128.
fn number(bytes: &mut Vec<u8>, mut number: u64) {
    while number > 0x7f {
        bytes.push(number as u8 | 0x80);
        number >>= 7;
    }
    bytes.push(number as u8);
}

/// An evaluation as a number: a one, two bits for each condition from the
/// first on -- 0 not evaluated, 1 false, 2 true -- and the outcome.
fn numbered(vector: &McdcVector) -> Option<u64> {
    let McdcVector { values, outcome } = vector;
    let conditions = values.iter().fold(1, |number, value| {
        number << 2 | value.map_or(0, |value| 1 + u64::from(value))
    });
    (values.len() <= NUMBERED_CONDITIONS).then_some(conditions << 1 | u64::from(*outcome))
}

/// Compact JSON, except that a string that is an id is a reference to it, and
/// that bytes, which no record holds, are JSON already.
struct References<'p, 'a> {
    places: &'p FastMap<&'a str, i64>,
    previous: &'p Cell<i64>,
    lengths: u64,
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
            if self.lengths & length_bit(fragment) != 0
                && let Some((id, place)) = self.places.get_key_value(fragment)
            {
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

    /// `record` as it was before it was packed, or none where it is not one
    /// that was.
    pub(crate) fn unpack(&self, record: &[u8]) -> Option<Vec<u8>> {
        let mut bytes = Vec::with_capacity(record.len() * 8);
        let mut packed = Packed {
            rest: record,
            place: 0,
            ids: &self.0,
        };
        while let Some(at) = packed
            .rest
            .iter()
            .position(|byte| matches!(*byte, REFERENCE..=EVENTS))
        {
            let (text, code) = packed.rest.split_at(at);
            bytes.extend_from_slice(text);
            packed.rest = &code[1..];
            match code[0] {
                REFERENCE => bytes.extend_from_slice(packed.id()?.as_bytes()),
                HITS => packed.list(&mut bytes, |packed, bytes| {
                    bytes.push(b'"');
                    bytes.extend_from_slice(packed.id()?.as_bytes());
                    bytes.push(b'"');
                    Some(())
                })?,
                EVENTS => packed.events(&mut bytes)?,
                _ => packed.list(&mut bytes, |packed, bytes| {
                    bytes.extend_from_slice(b"{\"id\":\"");
                    bytes.extend_from_slice(packed.id()?.as_bytes());
                    bytes.extend_from_slice(b"\",\"vectors\":");
                    packed.list(bytes, Packed::evaluation)?;
                    bytes.push(b'}');
                    Some(())
                })?,
            }
        }
        bytes.extend_from_slice(packed.rest);
        Some(bytes)
    }
}

/// A packed record being read: none where what comes is not as it is written.
struct Packed<'a> {
    rest: &'a [u8],
    /// Where in the table the last id was.
    place: i64,
    ids: &'a [String],
}

impl<'a> Packed<'a> {
    /// A number of nine bytes at most, which is less than 2^63.
    fn number(&mut self) -> Option<u64> {
        let mut number = 0;
        for length in 0..9 {
            let (byte, rest) = self.rest.split_first()?;
            self.rest = rest;
            number |= u64::from(byte & 0x7f) << (7 * length);
            if *byte < 0x80 {
                return Some(number);
            }
        }
        None
    }

    fn id(&mut self) -> Option<&'a str> {
        let number = self.number()?;
        // From a place in the table, by less than 2^62: no overflow.
        self.place += signed(number);
        let id = self.ids.get(usize::try_from(self.place).ok()?)?;
        Some(id)
    }

    /// As many of what `item` writes as the number that comes says.
    fn list(
        &mut self,
        bytes: &mut Vec<u8>,
        item: impl Fn(&mut Self, &mut Vec<u8>) -> Option<()>,
    ) -> Option<()> {
        bytes.push(b'[');
        for index in 0..self.number()? {
            if index > 0 {
                bytes.push(b',');
            }
            item(self, bytes)?;
        }
        bytes.push(b']');
        Some(())
    }

    /// Recreate the exact eventRuns.data array, including its single
    /// reference counts. Read lengths incrementally, as for the other lists.
    fn events(&mut self, bytes: &mut Vec<u8>) -> Option<()> {
        let mut phase = 0;
        bytes.push(b'[');
        for i in 0..self.number()? {
            if i != 0 {
                bytes.push(b',');
            }
            let code = self.number()?;
            if code & 1 == 1 {
                let delta = signed(self.number()?);
                phase = self.number()?;
                serde_json::to_writer(&mut *bytes, &delta).unwrap();
            } else {
                bytes.push(b'1');
            }
            bytes.push(b',');
            serde_json::to_writer(&mut *bytes, &phase).unwrap();
            bytes.extend_from_slice(b",1,");
            serde_json::to_writer(&mut *bytes, &signed(code >> 1)).unwrap();
        }
        bytes.push(b']');
        Some(())
    }

    /// An evaluation, from its number.
    fn evaluation(&mut self, bytes: &mut Vec<u8>) -> Option<()> {
        let truth = |value: bool| if value { &b"true"[..] } else { b"false" };
        let number = self.number()?;
        let (conditions, outcome) = (number >> 1, number & 1 == 1);
        // The one they begin with is at an even place.
        let begins = conditions.checked_ilog2().filter(|place| place % 2 == 0)?;
        bytes.extend_from_slice(b"{\"values\":[");
        for place in (0..begins).step_by(2).rev() {
            bytes.extend_from_slice(match conditions >> place & 3 {
                0 => b"null",
                1 => truth(false),
                2 => truth(true),
                _ => return None,
            });
            if place > 0 {
                bytes.push(b',');
            }
        }
        bytes.extend_from_slice(b"],\"outcome\":");
        bytes.extend_from_slice(truth(outcome));
        bytes.push(b'}');
        Some(())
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

    #[test]
    fn event_references_preserve_every_sequence_jump_and_phase() {
        assert_eq!(
            unpacked(&[], &PackedEvents::new(0).0).as_deref(),
            Some("[]")
        );
        let mut events = PackedEvents::new(5);
        events.push(1, 0, 0, true);
        events.push(1, 0, -1, false);
        events.push(289, 0, 3100, false);
        events.push(-241, 1, -1052, true);
        events.push(1, 1, 186, false);
        let text = "[1,0,1,0,1,0,1,-1,289,0,1,3100,-241,1,1,-1052,1,1,1,186]";
        assert_eq!(unpacked(&[], &events.0).as_deref(), Some(text));
        for n in 1..events.0.len() {
            assert_eq!(unpacked(&[], &events.0[..n]), None);
        }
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

    #[test]
    fn lengths_that_share_a_bit_still_require_the_exact_id() {
        let long = "x".repeat(65);
        let other = "y".repeat(129);
        let ids = ["a", long.as_str()];
        let strings = ["a", long.as_str(), "b", other.as_str(), "a"];
        let packed = Packer::new(&ids, &[]).pack(&strings, &Cell::new(0));
        assert_eq!(
            packed
                .windows(2)
                .filter(|pair| *pair == [b'"', REFERENCE])
                .count(),
            3
        );
        assert_eq!(
            unpacked(&ids, &packed).unwrap(),
            serde_json::to_string(&strings).unwrap()
        );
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
            assert_eq!(packed, Packer::new(&ids, &[]).pack_result(result));
            assert_eq!(
                unpacked(&ids, &packed).unwrap(),
                serde_json::to_string(result).unwrap()
            );
        }
    }

    /// Decisions are one run of numbers where each has its place and its
    /// evaluations fit one: at the most conditions that do, and one more; and
    /// a hit or a decision the table has not leaves the rest as they were.
    #[test]
    fn a_snapshot_that_is_not_all_numbers_is_written_out() {
        let ids = ["a", "b", "c"];
        let evaluated = |id: &str, conditions: usize| {
            let values = [Some(true), None, Some(false)];
            let values = values.into_iter().cycle().take(conditions).collect();
            DecisionSnapshot {
                id: id.into(),
                vectors: vec![
                    McdcVector {
                        values,
                        outcome: true,
                    },
                    McdcVector {
                        values: Vec::new(),
                        outcome: false,
                    },
                ],
            }
        };
        let packed = |decisions, hits: &[&str]| {
            let hits = hits.iter().map(|hit| (*hit).to_owned()).collect::<Vec<_>>();
            let snapshot = RuntimeSnapshot {
                decisions,
                hits: hits.into(),
                ..RuntimeSnapshot::default()
            };
            let packer = Packer::new(&ids, &[]);
            let previous = Cell::new(0);
            let packed = PackedSnapshot {
                snapshot: &snapshot,
                packer: &packer,
                previous: &previous,
            };
            let bytes = packed.bytes();
            assert_eq!(
                unpacked(&ids, &bytes).unwrap(),
                serde_json::to_string(&snapshot).unwrap()
            );
            [&b"\"decisions\":\x03"[..], b"\"hits\":\x02"]
                .map(|run| memchr::memmem::find(&bytes, run).is_some())
        };
        assert_eq!(
            packed(vec![evaluated("c", 30), evaluated("b", 2)], &["a", "c"]),
            [true, true]
        );
        assert_eq!(
            packed(vec![evaluated("b", 1), evaluated("c", 31)], &["b"]),
            [false, true]
        );
        assert_eq!(
            packed(
                vec![evaluated("b", 1), evaluated("elsewhere", 1)],
                &["c", "a \"x\""]
            ),
            [false, false]
        );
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
                lengths: packer.lengths,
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
        assert_eq!(unpacked(&ids, b"\x02\x00").unwrap(), "[]");
        assert_eq!(
            unpacked(&ids, b"\x03\x01\x02\x01\x0d").unwrap(),
            r#"[{"id":"b","vectors":[{"values":[true],"outcome":true}]}]"#
        );
        for damaged in [
            // Past the table, before it, cut short, and endless.
            &b"\"\x01\x04\""[..],
            b"\"\x01\x01\"",
            b"\"\x01\x02\"\x01\xff\xff\xff\xff\xff\xff\xff\xff\x7f\"",
            b"\"\x01\x02\"\x01\xfe\xff\xff\xff\xff\xff\xff\xff\x7f\"",
            b"\"\x01",
            b"\"\x01\x80",
            b"\"\x01\x80\x80\x80\x80\x80\x80\x80\x80\x80\x80\x01\"",
            // Hits without a number of them, fewer than it says, and of none.
            b"\x02",
            b"\x02\x02\x02",
            b"\x02\x01\x04",
            // Decisions alike, and one without its evaluations.
            b"\x03",
            b"\x03\x01\x04",
            b"\x03\x01\x02",
            b"\x03\x01\x02\x01",
            // Evaluations that do not say where they begin, and one of a
            // condition that is nothing.
            b"\x03\x01\x02\x01\x01",
            b"\x03\x01\x02\x01\x04",
            b"\x03\x01\x02\x01\x0e",
        ] {
            assert_eq!(unpacked(&ids, damaged), None, "{damaged:?}");
        }
        assert!(Ids::read(b"{}").is_err());
    }
}
