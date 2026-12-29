//! Problems the server causes on purpose.

use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Fault {
    /// Answers with this status and R2 error code.
    Error { status: u16, code: String },
    /// Closes the connection without an answer. Uploads are cut off after the first bytes.
    Drop,
    /// Does the work, but the answer is lost.
    LoseAnswer,
    /// Reports a different ETag than the stored one.
    WrongEtag,
    /// Reports or sends one byte less than there is.
    WrongLength,
    /// Waits before answering.
    Delay { milliseconds: u64 },
}

/// Applies a fault to some of the requests for one operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    /// An S3 operation such as "UploadPart", or "*" for all.
    pub operation: String,
    /// How many matching requests succeed first.
    #[serde(default)]
    pub skip: u32,
    /// How many matching requests are affected after that. Without a value, all of them.
    #[serde(default)]
    pub count: Option<u32>,
    pub fault: Fault,
}

impl Rule {
    pub fn new(operation: &str, fault: Fault) -> Self {
        Self {
            operation: operation.to_owned(),
            skip: 0,
            count: None,
            fault,
        }
    }

    pub fn after(mut self, skip: u32) -> Self {
        self.skip = skip;
        self
    }

    pub fn times(mut self, count: u32) -> Self {
        self.count = Some(count);
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Faults {
    /// Limits every upload and download. Zero means no limit.
    pub bytes_per_second: u64,
    pub rules: Vec<Rule>,
}

impl Faults {
    /// The fault for this request, if any. Every matching rule counts it.
    pub fn next(&mut self, operation: &str) -> Option<Fault> {
        let mut result = None;
        for rule in &mut self.rules {
            if rule.operation != "*" && rule.operation != operation {
                continue;
            }
            if rule.skip > 0 {
                rule.skip -= 1;
            } else if rule.count != Some(0) {
                rule.count = rule.count.map(|count| count - 1);
                result.get_or_insert(rule.fault.clone());
            }
        }
        result
    }

    pub fn time_for(&self, bytes: usize) -> Option<Duration> {
        (self.bytes_per_second > 0)
            .then(|| Duration::from_secs_f64(bytes as f64 / self.bytes_per_second as f64))
    }
}

pub fn slow_down() -> Fault {
    Fault::Error {
        status: 503,
        code: "SlowDown".to_owned(),
    }
}
