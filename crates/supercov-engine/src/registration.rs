//! The ids of tests whose processes leave them to be worked out.
//!
//! A node:test, Mocha, AVA, tap or Bun test's id is a SHA-256 of what names
//! it. A process that runs ten tests ends before V8 has compiled a function
//! that hashes ten names, and took longer over them than over many a test. A
//! test's record says what names it instead, and this gives the id `idOf`
//! gives in `runnerEvidence.cjs`.

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// What names a test beside its runner, file, name and role: where it is
/// registered, the id of the test it is a subtest of, and, for all but the
/// first of the registrations alike in all of this, which of them it is.
#[derive(Default, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct Registration {
    line: Option<u64>,
    column: Option<u64>,
    parent: Option<String>,
    ordinal: Option<u64>,
}

impl Registration {
    pub(crate) fn test_id(
        &self,
        runner: &str,
        file: Option<&str>,
        name: &str,
        role: &str,
    ) -> String {
        let file = file.unwrap_or("unknown");
        let (line, column) = (self.line.unwrap_or(0), self.column.unwrap_or(0));
        let mut more = Vec::<Value>::new();
        if role == "setup" {
            more.extend(["role", "setup"].map(Value::from));
        }
        if let Some(parent) = &self.parent {
            more.extend(["parent", parent].map(Value::from));
        }
        if let Some(ordinal) = self.ordinal {
            more.extend(["registration".into(), ordinal.into()]);
        }
        let key = if more.is_empty() {
            format!("{runner}\0{file}\0{line}\0{column}\0{name}")
        } else {
            let named = [
                "registration-v2".into(),
                runner.into(),
                file.into(),
                line.into(),
                column.into(),
                name.into(),
            ];
            Value::Array(named.into_iter().chain(more).collect()).to_string()
        };
        let digits = Sha256::digest(key)[..12]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        format!("{runner}:{digits}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_s_id_is_the_one_its_adapter_gives() {
        // What `runnerTestId` and `recordedTestId` give for each
        // (tests/runtime/registration-identity.test.mjs).
        let shared = include_str!("../../../tests/runtime/fixtures/registrations.json");
        let rows = serde_json::from_str::<Vec<Value>>(shared).unwrap();
        for row in &rows {
            let record = &row["record"];
            let id = Registration::deserialize(&record["registration"])
                .unwrap()
                .test_id(
                    record["provenance"]["runner"].as_str().unwrap(),
                    record["testFile"].as_str(),
                    record["test"].as_str().unwrap(),
                    record["role"].as_str().unwrap_or("test"),
                );
            assert_eq!(id, row["id"], "{row}");
        }
        assert_eq!(rows.len(), 6);
    }
}
