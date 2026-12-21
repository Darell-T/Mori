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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    Open,
    Resolved,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredFinding {
    pub status: FindingStatus,
    pub report: FindingReport,
}

impl StoredFinding {
    pub fn is_open_blocker(&self) -> bool {
        self.status == FindingStatus::Open && self.report.can_block()
    }
}

pub fn parse_stored_finding(value: &serde_json::Value) -> Result<StoredFinding, serde_json::Error> {
    serde_json::from_value(value.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_finding_status_round_trips_through_json() {
        let report = FindingReport {
            severity: Severity::Important,
            kind: Kind::Bug,
            class: "logic".to_owned(),
            location: Location {
                path: "src/lib.rs".to_owned(),
                line: 4,
            },
            problem: "wrong sign".to_owned(),
            evidence: "expected 1 got -1".to_owned(),
            fixed_when: "returns 1".to_owned(),
            probes: vec!["cargo test".to_owned()],
        };
        for status in [FindingStatus::Open, FindingStatus::Resolved] {
            let stored = StoredFinding {
                status,
                report: report.clone(),
            };
            let value = serde_json::to_value(&stored).unwrap();
            let back: StoredFinding = serde_json::from_value(value).unwrap();
            assert_eq!(back, stored);
        }
        let bad = serde_json::json!({ "status": "unknown", "report": report });
        assert!(serde_json::from_value::<StoredFinding>(bad).is_err());
    }

    #[test]
    fn is_open_blocker_requires_open_important_non_design() {
        let make = |status, severity, kind| StoredFinding {
            status,
            report: FindingReport {
                severity,
                kind,
                class: "logic".to_owned(),
                location: Location {
                    path: "src/lib.rs".to_owned(),
                    line: 1,
                },
                problem: "p".to_owned(),
                evidence: "e".to_owned(),
                fixed_when: "f".to_owned(),
                probes: vec!["cargo test".to_owned()],
            },
        };
        assert!(make(FindingStatus::Open, Severity::Important, Kind::Bug).is_open_blocker());
        assert!(!make(FindingStatus::Resolved, Severity::Important, Kind::Bug).is_open_blocker());
        assert!(!make(FindingStatus::Open, Severity::Important, Kind::Design).is_open_blocker());
        assert!(!make(FindingStatus::Open, Severity::Nit, Kind::Bug).is_open_blocker());
        assert!(!make(FindingStatus::Resolved, Severity::Nit, Kind::Design).is_open_blocker());
    }
}
