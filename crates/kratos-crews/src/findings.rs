use serde::{Deserialize, Serialize};

pub use kratos_protocol::crews::{FindingId, FindingIdError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Important,
    PreExisting,
    Nit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Bug,
    Constraint,
    Requirement,
    Design,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Bug => "bug",
            Kind::Constraint => "constraint",
            Kind::Requirement => "requirement",
            Kind::Design => "design",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub path: String,
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindingReport {
    pub severity: Severity,
    pub kind: Kind,
    pub class: String,
    pub location: Location,
    pub problem: String,
    pub evidence: String,
    pub fixed_when: String,
    pub probes: Vec<String>,
}

impl FindingReport {
    pub fn can_block(&self) -> bool {
        self.severity == Severity::Important && self.kind != Kind::Design
    }
}
