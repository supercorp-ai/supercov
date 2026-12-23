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

use std::io::{self, Write};

use serde::Serialize;
use serde_json::ser::{CharEscape, Formatter};

use crate::{
    coverage_report::{CoverageManifest, RawTestResult},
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
pub(crate) struct Packer<'a>(FastMap<&'a str, i64>);

impl<'a> Packer<'a> {
    pub(crate) fn new(ids: &[&'a str]) -> Self {
        Self(ids.iter().copied().zip(0..).collect())
    }

    pub(crate) fn pack(&self, record: &impl Serialize) -> Vec<u8> {
        let mut bytes = Vec::new();
        let formatter = References {
            places: &self.0,
            previous: 0,
            at_start: false,
            held: None,
        };
        record
            .serialize(&mut serde_json::Serializer::with_formatter(
                &mut bytes, formatter,
            ))
            .expect("plain data serializes");
        bytes
    }
}

/// Compact JSON, except that a string that is an id is a reference to it.
struct References<'p, 'a> {
    places: &'p FastMap<&'a str, i64>,
    previous: i64,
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
            let distance = place - self.previous;
            self.previous = place;
            writer.write_all(&[REFERENCE])?;
            // Zigzag: the sign in the lowest bit, so a step back is short too.
            write_number(writer, ((distance << 1) ^ (distance >> 63)) as u64)?;
        }
        writer.write_all(b"\"")
    }
}

fn write_number<W: ?Sized + Write>(writer: &mut W, mut number: u64) -> io::Result<()> {
    // Seven bits a byte, so ten hold any number. A record has a number for
    // each id it names: a buffer allocated for each was a sixth of its time.
    let mut encoded = [0; 10];
    let mut length = 0;
    while number > 0x7f {
        encoded[length] = number as u8 | 0x80;
        number >>= 7;
        length += 1;
    }
    encoded[length] = number as u8;
    writer.write_all(&encoded[..=length])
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
        let packed = Packer::new(&ids).pack(&record);
        assert!(packed.len() < 160, "{}", packed.len());
        assert_eq!(
            unpacked(&ids, &packed).unwrap(),
            serde_json::to_string(&record).unwrap()
        );
        let plain = br#"{"hits":["elsewhere"]}"#;
        assert_eq!(unpacked(&ids, plain).unwrap().as_bytes(), plain);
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
        let packer = Packer::new(&ids);
        let record = ["b", "a\n", "c"];
        let write = |room| {
            let mut writer = Full { room };
            let formatter = References {
                places: &packer.0,
                previous: 0,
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
        let length = packer.pack(&record).len();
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
