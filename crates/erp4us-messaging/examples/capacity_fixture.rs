//! Strict reader for the pinned UI #108 test data, not a capacity API.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{env, error::Error, fs};

const BACKEND_REVISION: &str = "e01778a103747bcaffecb071f732da994fb0a990";
const TECH: &str = "technician-T1";
const CALENDAR: &str = "calendar";
const LOAD: &str = "exclusive capacity";
const QUALIFICATION: &str = "qualification";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    fixture_version: u32,
    backend_revision: String,
    scope: Scope,
    as_of: String,
    build: Build,
    unknown: Window,
    service: Service,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    tenant: String,
    organization: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Build {
    job: String,
    source: Revision,
    skill: String,
    requested: Window,
    bench_swap: Window,
    suggested: Window,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Service {
    job: String,
    source: Revision,
    skill: String,
    requested: Window,
    suggested: Window,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    source: String,
    number: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Window {
    interval: Interval,
    person: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    bench: Option<String>,
    state: String,
    findings: Vec<Finding>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Interval {
    start: String,
    end: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Finding {
    resource: Resource,
    requirement: String,
    state: String,
    reason: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    source: Option<Revision>,
    assignments: Vec<Assignment>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Resource {
    role: String,
    name: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    job: String,
    interval: Interval,
}

fn interval(start: u32, end: u32) -> Value {
    json!({
        "start": format!("2030-01-15T{start:02}:00:00Z"),
        "end": format!("2030-01-15T{end:02}:00:00Z"),
    })
}

fn finding(role: &str, name: &str, requirement: &str) -> Value {
    json!({
        "resource": {"role": role, "name": name},
        "requirement": requirement,
        "state": "verified",
        "reason": "verified for entire interval",
        "source": {"source": format!("{name}/{requirement}"), "number": 3},
        "assignments": [],
    })
}

fn window(start: u32, end: u32, bench: Option<&str>, state: &str) -> Value {
    let mut findings = vec![
        finding("person", TECH, CALENDAR),
        finding("person", TECH, LOAD),
        finding("person", TECH, QUALIFICATION),
    ];
    if let Some(bench) = bench {
        findings.extend([
            finding("bench", bench, CALENDAR),
            finding("bench", bench, LOAD),
        ]);
    }
    json!({
        "interval": interval(start, end),
        "person": TECH,
        "bench": bench,
        "state": state,
        "findings": findings,
    })
}

fn committed(row: &mut Value, job: &str) {
    row["state"] = json!("blocked");
    row["reason"] = json!("committed assignment");
    row["assignments"] = json!([{"job": job, "interval": interval(10, 12)}]);
}

fn expected_fixture() -> Value {
    // Enumerate the reported fixture observations; do not evaluate scheduling facts.
    let mut requested = window(11, 13, Some("bench-A"), "blocked");
    committed(&mut requested["findings"][1], "build-X");
    committed(&mut requested["findings"][4], "build-X");

    let mut swap = window(11, 13, Some("bench-B"), "blocked");
    committed(&mut swap["findings"][1], "build-X");
    swap["findings"][3]["state"] = json!("blocked");
    swap["findings"][3]["reason"] = json!("downtime");

    let mut unknown = window(13, 15, Some("bench-B"), "unknown");
    unknown["findings"][2]["state"] = json!("unknown");
    unknown["findings"][2]["reason"] = json!("missing evidence");
    unknown["findings"][2]["source"] = Value::Null;

    let mut project = window(10, 12, None, "blocked");
    committed(&mut project["findings"][1], "project-X");

    json!({
        "fixture_version": 1,
        "backend_revision": BACKEND_REVISION,
        "scope": {"tenant": "synthetic-tenant", "organization": "synthetic-organization"},
        "as_of": "2030-01-15T09:00:00Z",
        "build": {
            "job": "build-Y",
            "source": {"source": "operation-Y", "number": 2},
            "skill": "acceptance-test",
            "requested": requested,
            "bench_swap": swap,
            "suggested": window(13, 15, Some("bench-B"), "verified"),
        },
        "unknown": unknown,
        "service": {
            "job": "project-Y",
            "source": {"source": "service-visit", "number": 1},
            "skill": "consulting",
            "requested": project,
            "suggested": window(12, 14, None, "verified"),
        },
    })
}

fn validate(raw: &[u8]) -> Result<(), Box<dyn Error>> {
    // Typed decoding rejects duplicate members and requires explicit nullable fields.
    let fixture: Fixture = serde_json::from_slice(raw)?;
    let actual: Value = serde_json::from_slice(raw)?;
    // Serde also accepts positional arrays for structs; this fixture uses objects.
    if actual != serde_json::to_value(fixture)? {
        return Err("Unexpected capacity fixture shape".into());
    }
    let expected = expected_fixture();
    for key in [
        "fixture_version",
        "backend_revision",
        "scope",
        "as_of",
        "build",
        "unknown",
        "service",
    ] {
        if actual[key] != expected[key] {
            return Err(format!("Unexpected capacity fixture evidence: {key}").into());
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut paths = env::args_os().skip(1);
    let valid = paths.next().ok_or("Expected a valid fixture path")?;
    validate(&fs::read(valid)?)?;
    for path in paths {
        if validate(&fs::read(&path)?).is_ok() {
            return Err(format!("Rust accepted {}", path.to_string_lossy()).into());
        }
    }
    Ok(())
}
