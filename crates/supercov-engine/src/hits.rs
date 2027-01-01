//! The obligations a snapshot says were reached.
//!
//! A run read back names each one. A frontend that has just read what its
//! suite recorded has them as places in one list of names, in order: on a
//! suite of 850 tests that reached 1.7 million of 8,400, a string for each
//! took longer to make, to look up again for the archive and to free than all
//! the rest of a run.

use std::sync::Arc;

use serde::{Deserialize, Serialize, Serializer};

#[derive(Clone)]
pub struct Hits(Kept);

#[derive(Clone)]
enum Kept {
    Names(Vec<String>),
    Places {
        names: Arc<[String]>,
        places: Vec<u32>,
    },
}

impl Hits {
    /// Those at `places` of `names`.
    pub(crate) fn at(names: &Arc<[String]>, places: Vec<u32>) -> Self {
        Self(Kept::Places {
            names: Arc::clone(names),
            places,
        })
    }

    pub fn len(&self) -> usize {
        match &self.0 {
            Kept::Names(names) => names.len(),
            Kept::Places { places, .. } => places.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        let (named, names, places) = match &self.0 {
            Kept::Names(names) => (&names[..], &[][..], &[][..]),
            Kept::Places { names, places } => (&[][..], &names[..], &places[..]),
        };
        let placed = places.iter().map(|place| &names[*place as usize]);
        named.iter().chain(placed).map(String::as_str)
    }

    /// Change their names.
    pub(crate) fn edit<R>(&mut self, edit: impl FnOnce(&mut Vec<String>) -> R) -> R {
        let mut names = match std::mem::take(self) {
            Self(Kept::Names(names)) => names,
            placed => placed.iter().map(str::to_owned).collect(),
        };
        let edited = edit(&mut names);
        *self = names.into();
        edited
    }

    /// Keep those `keep` says of, in order.
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        match &mut self.0 {
            Kept::Names(names) => names.retain(|name| keep(name)),
            Kept::Places { names, places } => places.retain(|place| keep(&names[*place as usize])),
        }
    }

    /// The list these are places in, where they are.
    pub(crate) fn names(&self) -> Option<&Arc<[String]>> {
        match &self.0 {
            Kept::Names(_) => None,
            Kept::Places { names, .. } => Some(names),
        }
    }

    /// These as places in `names`, where they are places in that very list.
    pub(crate) fn places_in(&self, names: &Arc<[String]>) -> Option<&[u32]> {
        match &self.0 {
            Kept::Places { names: own, places } if Arc::ptr_eq(own, names) => Some(places),
            _ => None,
        }
    }
}

impl Default for Hits {
    fn default() -> Self {
        Self(Kept::Names(Vec::new()))
    }
}

impl From<Vec<String>> for Hits {
    fn from(names: Vec<String>) -> Self {
        Self(Kept::Names(names))
    }
}

impl FromIterator<String> for Hits {
    fn from_iter<I: IntoIterator<Item = String>>(names: I) -> Self {
        Self(Kept::Names(names.into_iter().collect()))
    }
}

/// By what they name, however they are kept.
impl PartialEq for Hits {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl Eq for Hits {}

#[cfg(test)]
impl<const N: usize> PartialEq<[&str; N]> for Hits {
    fn eq(&self, names: &[&str; N]) -> bool {
        self.iter().eq(names.iter().copied())
    }
}

impl std::fmt::Debug for Hits {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_list().entries(self.iter()).finish()
    }
}

impl Serialize for Hits {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for Hits {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
impl schemars::JsonSchema for Hits {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        Vec::<String>::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        Vec::<String>::json_schema(generator)
    }

    fn inline_schema() -> bool {
        true
    }
}

/// Places in a list, each once and in order: a test names many, next to each
/// other, so marking them costs less than sorting them.
pub(crate) struct Marks(Vec<u64>);

impl Marks {
    /// None of `length` places.
    pub(crate) fn new(length: usize) -> Self {
        Self(vec![0; length.div_ceil(64)])
    }

    pub(crate) fn mark(&mut self, place: u32) {
        self.0[place as usize / 64] |= 1 << (place % 64);
    }

    /// Look up the index of a marked place in the ordered result. Store
    /// one count per word and count the earlier bits in that word on demand.
    pub(crate) fn ranks(&self) -> impl Fn(u32) -> usize + '_ {
        let mut total = 0;
        let before = self
            .0
            .iter()
            .map(|word| {
                let start = total;
                total += word.count_ones() as usize;
                start
            })
            .collect::<Vec<_>>();
        move |place| {
            let word = place as usize / 64;
            let earlier = self.0[word] & ((1_u64 << (place % 64)) - 1);
            before[word] + earlier.count_ones() as usize
        }
    }

    pub(crate) fn ordered(self) -> Vec<u32> {
        let marked = self.0.iter().map(|marks| marks.count_ones() as usize);
        let mut places = Vec::with_capacity(marked.sum());
        (0_u32..).zip(self.0).for_each(|(word, mut marks)| {
            while marks != 0 {
                places.push(word * 64 + marks.trailing_zeros());
                marks &= marks - 1;
            }
        });
        places
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_what_they_name() {
        let names: Arc<[String]> = ["a", "b", "c"].map(String::from).into();
        let placed = Hits::at(&names, vec![0, 2]);
        let named = Hits::from(vec!["a".to_owned(), "c".to_owned()]);
        assert_eq!(placed, named);
        assert_ne!(placed, Hits::default());
        assert_eq!((placed.len(), named.len()), (2, 2));
        assert!(Hits::default().is_empty() && !placed.is_empty());
        assert_eq!(format!("{placed:?}"), r#"["a", "c"]"#);
        for hits in [&placed, &named] {
            let json = serde_json::to_string(hits).unwrap();
            assert_eq!(json, r#"["a","c"]"#);
            assert_eq!(serde_json::from_str::<Hits>(&json).unwrap(), *hits);
        }
        assert!(serde_json::from_str::<Hits>("[1]").is_err());
        assert_eq!(placed.places_in(&names), Some(&[0, 2][..]));
        assert!(placed.places_in(&names.to_vec().into()).is_none());
        assert!(named.places_in(&names).is_none() && named.names().is_none());
        assert!(placed.names().is_some());
        for hits in [&placed, &named] {
            let mut kept = hits.clone();
            kept.retain(|name| name != "a");
            assert_eq!(kept, ["c"]);
        }
        for mut hits in [placed, named] {
            hits.edit(|names| names.push("d".to_owned()));
            assert_eq!(hits.iter().collect::<Vec<_>>(), ["a", "c", "d"]);
        }
    }
}
