//! JSON as a test's own process recorded it. A string of JavaScript or Python
//! can hold half of a surrogate pair, which is no character, and so can a
//! test's title: one that says how such a text is handled does. `JSON.stringify`
//! and `json.dumps` write it as an escape that `serde_json` refuses, and one
//! title lost the whole run. It is read as U+FFFD, which is what a terminal
//! shows of it.

use serde::de::DeserializeOwned;

/// The UTF-16 unit an escape at the start of `json` names.
fn unit(json: &[u8]) -> Option<u16> {
    let digits = json.strip_prefix(b"\\u")?.get(..4)?;
    digits.iter().try_fold(0, |unit, digit| {
        Some(unit << 4 | char::from(*digit).to_digit(16)? as u16)
    })
}

/// Writes `\ufffd`, which is as long, over every escape of half a pair; whether
/// there was one.
pub(crate) fn mend(json: &mut [u8]) -> bool {
    let (mut at, mut mended) = (0, false);
    while let Some(before) = memchr::memchr(b'\\', &json[at..]) {
        at += before;
        at += match unit(&json[at..]) {
            Some(0xd800..=0xdbff) if matches!(unit(&json[at + 6..]), Some(0xdc00..=0xdfff)) => 12,
            Some(0xd800..=0xdfff) => {
                json[at + 2..at + 6].copy_from_slice(b"fffd");
                mended = true;
                6
            }
            // What it escapes can be a backslash too.
            _ => 2.min(json.len() - at),
        };
    }
    mended
}

/// As `serde_json::from_slice`, which such a title costs a second reading.
pub(crate) fn from_slice<T: DeserializeOwned>(json: &[u8]) -> serde_json::Result<T> {
    serde_json::from_slice(json).or_else(|error| {
        let mut json = json.to_vec();
        if mend(&mut json) {
            serde_json::from_slice(&json)
        } else {
            Err(error)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_a_pair_is_read_as_the_replacement_character() {
        for (json, text) in [
            (r#""\ud83d of a pair""#, Some("\u{fffd} of a pair")),
            (r#""the other: \uDE00""#, Some("the other: \u{fffd}")),
            (
                r#""\ud83d\ud83d\ude00\ude00""#,
                Some("\u{fffd}\u{1f600}\u{fffd}"),
            ),
            (
                r#""\\\ud83d \\ud83d \n\u00e9""#,
                Some("\\\u{fffd} \\ud83d \né"),
            ),
            (r#""\ud83d\u0041""#, Some("\u{fffd}A")),
            // What is no JSON for another reason stays none.
            (r#""\ud8"#, None),
            (r#""\ud83d"#, None),
            (r#""\ud83d\"#, None),
            (r#""\uzzzz""#, None),
        ] {
            assert_eq!(
                from_slice::<String>(json.as_bytes()).ok().as_deref(),
                text,
                "{json}"
            );
        }
        let mut whole = br#"{"title":"\ud83d\ude00 \\ud83d"}"#.to_vec();
        assert!(!mend(&mut whole));
    }
}
