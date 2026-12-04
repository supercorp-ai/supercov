use serde::Serialize;
use serde_json::Value;
use supercov_contracts::{AGENT_JSON_MAX_BYTES, AGENT_JSON_SCHEMA_VERSION, AgentPagination};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    AmbiguousSelector,
    DecisionNotFound,
    FilterUnavailable,
    InternalError,
    InvalidArgument,
    MinimizationComplexityLimit,
    NoRuns,
    ResponseTooLarge,
    RunNotFound,
    ScopeUnavailable,
    SourceNotFound,
    TargetUnreachable,
    TestFilterEmpty,
    TestNotFound,
    UnattributedEvidence,
    UnknownCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseTooLarge {
    pub actual_bytes: usize,
    pub max_bytes: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SuccessEnvelope<'a, T> {
    schema_version: u32,
    ok: bool,
    command: &'a str,
    data: &'a T,
    #[serde(skip_serializing_if = "Option::is_none")]
    pagination: Option<&'a AgentPagination>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FailureEnvelope<'a> {
    schema_version: u32,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<&'a str>,
    error: &'a AgentError,
}

fn newline_json<T: Serialize>(value: &T) -> Result<String, serde_json::Error> {
    let mut json = serde_json::to_string(value).expect("plain data serializes");
    json.push('\n');
    Ok(json)
}

pub fn pagination(offset: usize, limit: usize, returned: usize, total: usize) -> AgentPagination {
    let next = offset.saturating_add(returned);
    let has_more = returned > 0 && next < total;
    AgentPagination {
        offset,
        limit,
        returned,
        total,
        has_more,
        next_offset: has_more.then_some(next),
    }
}

pub fn success<T: Serialize>(
    command: &str,
    data: &T,
    page: Option<&AgentPagination>,
) -> Result<String, ResponseTooLarge> {
    // `--limit 0` asks for every entry; the page says how many that was.
    let every;
    let page = match page {
        Some(page) if page.limit == usize::MAX => {
            every = AgentPagination {
                limit: page.total,
                ..page.clone()
            };
            Some(&every)
        }
        other => other,
    };
    // A test fault leaves room for no reply: each command's answer to one
    // too large runs under test.
    let max_bytes = crate::fault::or("reply-too-large", || 0, || AGENT_JSON_MAX_BYTES);
    // Kept only while it fits, and counted past that: every entry of a large
    // run, asked for at once, was a gigabyte of text written only to be
    // measured and refused.
    let mut reply = Bounded {
        kept: Vec::new(),
        max_bytes,
        written: 0,
    };
    serde_json::to_writer(
        &mut reply,
        &SuccessEnvelope {
            schema_version: AGENT_JSON_SCHEMA_VERSION,
            ok: true,
            command,
            data,
            pagination: page,
        },
    )
    .expect("serializing a Supercov JSON envelope must not fail");
    // The reply ends with its newline.
    let actual_bytes = reply.written + 1;
    if actual_bytes > max_bytes {
        return Err(ResponseTooLarge {
            actual_bytes,
            max_bytes,
        });
    }
    let mut json = String::from_utf8(reply.kept).expect("serde_json writes UTF-8");
    json.push('\n');
    Ok(json)
}

/// A writer that keeps what it is given up to `max_bytes` and counts all of
/// it.
struct Bounded {
    kept: Vec<u8>,
    max_bytes: usize,
    written: usize,
}

impl std::io::Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.written += bytes.len();
        if self.written <= self.max_bytes {
            self.kept.extend_from_slice(bytes);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn failure(command: Option<&str>, error: &AgentError) -> String {
    let envelope = FailureEnvelope {
        schema_version: AGENT_JSON_SCHEMA_VERSION,
        ok: false,
        command,
        error,
    };
    let json = newline_json(&envelope).expect("serializing a Supercov error must not fail");
    if json.len() <= AGENT_JSON_MAX_BYTES {
        return json;
    }

    let mut truncated = error.clone();
    truncated.message = truncated.message.chars().take(1_000).collect();
    truncated.details = None;
    newline_json(&FailureEnvelope {
        error: &truncated,
        ..envelope
    })
    .expect("serializing a truncated Supercov error must not fail")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn success_is_byte_identical_to_the_frozen_golden() {
        let actual = success(
            "coverage.summary",
            &json!({"run": "run-123", "coverage": {"lines": 100}}),
            None,
        )
        .unwrap();
        assert_eq!(
            actual,
            include_str!("../test-assets/agent/agent-success.json")
        );
    }

    #[test]
    fn pagination_is_byte_identical_to_the_frozen_golden() {
        let page = pagination(20, 20, 1, 21);
        let actual = success(
            "coverage.gaps",
            &json!({"gaps": [{"file": "src/example.ts"}]}),
            Some(&page),
        )
        .unwrap();
        assert_eq!(actual, include_str!("../test-assets/agent/agent-page.json"));
    }

    #[test]
    fn errors_are_byte_identical_to_the_frozen_golden() {
        let actual = failure(
            Some("coverage.file"),
            &AgentError {
                code: ErrorCode::SourceNotFound,
                message: "Source file not found: missing.ts".into(),
                retryable: false,
                details: Some(json!({"selector": "missing.ts"})),
            },
        );
        assert_eq!(
            actual,
            include_str!("../test-assets/agent/agent-error.json")
        );
    }

    #[test]
    fn success_enforces_the_agent_context_budget() {
        let result = success("coverage.file", &"x".repeat(AGENT_JSON_MAX_BYTES), None);
        assert!(matches!(
            result,
            Err(ResponseTooLarge {
                max_bytes: AGENT_JSON_MAX_BYTES,
                ..
            })
        ));
    }

    /// A reply is measured whole, the newline it ends with included, and
    /// kept only while it fits: one byte over is refused with its size, as
    /// when it was written out first.
    #[test]
    fn a_reply_s_size_is_counted_whole_and_its_text_kept_only_while_it_fits() {
        let envelope = |data: &str| {
            let mut json = serde_json::to_string(&SuccessEnvelope {
                schema_version: AGENT_JSON_SCHEMA_VERSION,
                ok: true,
                command: "coverage.file",
                data: &data,
                pagination: None,
            })
            .unwrap();
            json.push('\n');
            json
        };
        let overhead = envelope("").len();
        let fits = "x".repeat(AGENT_JSON_MAX_BYTES - overhead);
        assert_eq!(
            success("coverage.file", &fits, None).unwrap(),
            envelope(&fits)
        );
        let over = format!("{fits}y");
        assert_eq!(
            success("coverage.file", &over, None),
            Err(ResponseTooLarge {
                actual_bytes: AGENT_JSON_MAX_BYTES + 1,
                max_bytes: AGENT_JSON_MAX_BYTES,
            })
        );
        let mut writer = Bounded {
            kept: Vec::new(),
            max_bytes: 1,
            written: 0,
        };
        std::io::Write::flush(&mut writer).unwrap();
    }

    #[test]
    fn a_failure_too_large_to_send_is_cut_to_its_first_thousand_characters() {
        let failed = failure(
            Some("coverage.file"),
            &AgentError {
                code: ErrorCode::SourceNotFound,
                message: "x".repeat(AGENT_JSON_MAX_BYTES),
                retryable: false,
                details: Some(json!({"selector": "missing.ts"})),
            },
        );
        assert!(failed.len() < 2_000, "{}", failed.len());
        let envelope: Value = serde_json::from_str(&failed).unwrap();
        assert_eq!(envelope["error"]["message"], "x".repeat(1_000));
        assert!(envelope["error"].get("details").is_none());
    }
}
