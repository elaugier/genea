//! Example genea extension: deterministic lifespan calculation.
//!
//! It speaks newline-delimited JSON-RPC 2.0 on stdio and does exactly one
//! thing: given a person and their events, compute an age. No network, no
//! filesystem access, no hidden state.

use std::io::{self, BufRead, Write};

use chrono::NaiveDate;
use serde_json::{Value, json};

pub const EXTENSION_ID: &str = "lifespan";
pub const PROTOCOL_VERSION: u32 = 1;
pub const TOOL_NAME: &str = "lifespan.compute";

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;

/// Runs the stdio loop until EOF or a `shutdown` request.
pub fn run() -> io::Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        match handle_line(&line) {
            Outcome::Ignore => {}
            Outcome::Reply(response) => write_response(&mut stdout, &response)?,
            Outcome::ReplyAndStop(response) => {
                write_response(&mut stdout, &response)?;
                break;
            }
        }
    }
    Ok(())
}

fn write_response(stdout: &mut impl Write, response: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *stdout, response)?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

enum Outcome {
    Ignore,
    Reply(Value),
    ReplyAndStop(Value),
}

fn handle_line(line: &str) -> Outcome {
    if line.trim().is_empty() {
        return Outcome::Ignore;
    }
    let request: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(error) => {
            return Outcome::Reply(rpc_error(
                &Value::Null,
                PARSE_ERROR,
                format!("JSON invalide : {error}"),
            ));
        }
    };
    let Some(id) = request.get("id").cloned() else {
        // Notification: no response.
        return Outcome::Ignore;
    };
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return Outcome::Reply(rpc_error(&id, INVALID_REQUEST, "méthode absente"));
    };
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    match method {
        "initialize" => Outcome::Reply(initialize(&id, &params)),
        "tools/list" => Outcome::Reply(rpc_result(
            &id,
            &json!({
                "tools": [{
                    "name": TOOL_NAME,
                    "description": "Calcule une durée de vie à partir des événements de naissance et de décès. Lecture seule.",
                    "input_schema": {
                        "type": "object",
                        "properties": {
                            "person": {
                                "type": "object",
                                "properties": {
                                    "id": {"type": "string"},
                                    "name": {"type": "string"}
                                },
                                "required": ["id"]
                            },
                            "events": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "kind": {"type": "string"},
                                        "date": {"type": "object"}
                                    }
                                }
                            }
                        },
                        "required": ["person", "events"]
                    }
                }]
            }),
        )),
        "tools/call" => Outcome::Reply(call_tool(&id, &params)),
        "shutdown" => Outcome::ReplyAndStop(rpc_result(&id, &json!({}))),
        other => Outcome::Reply(rpc_error(
            &id,
            METHOD_NOT_FOUND,
            format!("méthode inconnue : {other}"),
        )),
    }
}

fn initialize(id: &Value, params: &Value) -> Value {
    let protocol = params
        .get("protocol_version")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if protocol != u64::from(PROTOCOL_VERSION) {
        return rpc_error(
            id,
            INVALID_PARAMS,
            format!("protocole {protocol} non pris en charge (attendu {PROTOCOL_VERSION})"),
        );
    }
    rpc_result(
        id,
        &json!({
            "protocol_version": PROTOCOL_VERSION,
            "extension": {
                "id": EXTENSION_ID,
                "name": "Durée de vie (exemple)",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }),
    )
}

fn call_tool(id: &Value, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    if name != TOOL_NAME {
        return rpc_error(id, METHOD_NOT_FOUND, format!("outil inconnu : {name}"));
    }
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !arguments.is_object() {
        return rpc_error(id, INVALID_PARAMS, "arguments doit être un objet");
    }
    let result = compute(&arguments);
    rpc_result(id, &serde_json::to_value(result).unwrap_or(Value::Null))
}

fn compute(arguments: &Value) -> Value {
    let person = arguments
        .get("person")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let name = person
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("(sans nom)");
    let person_id = person.get("id").and_then(Value::as_str).unwrap_or("");
    let events = arguments
        .get("events")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);

    let birth = event_date(events, "birth");
    let death = event_date(events, "death");

    let (Some(birth), Some(death)) = (birth, death) else {
        let mut missing = Vec::new();
        if birth.is_none() {
            missing.push("naissance");
        }
        if death.is_none() {
            missing.push("décès");
        }
        return json!({
            "content": [{
                "type": "text",
                "text": format!(
                    "{name} : durée de vie incalculable ({} manquante).",
                    missing.join(" et ")
                ),
            }],
            "structured": {
                "person_id": person_id,
                "name": name,
                "status": "insufficient_data",
                "missing": missing,
                "birth": birth.map(format_date),
                "death": death.map(format_date),
            },
            "is_error": false,
        });
    };

    let age_days = age_in_days(birth, death);
    // A death before the birth is contradictory data, not an age of zero.
    if raw_years(birth, death) < 0 || age_days.is_some_and(|days| days < 0) {
        return json!({
            "content": [{
                "type": "text",
                "text": format!(
                    "{name} : dates incohérentes, le décès ({}) précède la naissance ({}).",
                    format_date(death),
                    format_date(birth)
                ),
            }],
            "structured": {
                "person_id": person_id,
                "name": name,
                "status": "inconsistent",
                "birth": format_date(birth),
                "death": format_date(death),
            },
            "is_error": true,
        });
    }
    let age_years = raw_years(birth, death);
    let precision = if birth.month.is_some()
        && death.month.is_some()
        && birth.day.is_some()
        && death.day.is_some()
    {
        "exact"
    } else if birth.month.is_some() && death.month.is_some() {
        "month"
    } else {
        "year"
    };
    let approximate = birth.approximate || death.approximate;
    let mut text = format!(
        "{name} : {age_years} ans ({} – {}).",
        format_date(birth),
        format_date(death)
    );
    if approximate {
        text.push_str(" Au moins une date est approximative.");
    }

    json!({
        "content": [{"type": "text", "text": text}],
        "structured": {
            "person_id": person_id,
            "name": name,
            "status": "ok",
            "birth": format_date(birth),
            "death": format_date(death),
            "age_years": age_years,
            "age_days": age_days,
            "precision": precision,
            "approximate": approximate,
        },
        "is_error": false,
    })
}

#[derive(Debug, Clone, Copy)]
struct DateParts {
    year: i32,
    month: Option<u32>,
    day: Option<u32>,
    approximate: bool,
}

fn event_date(events: &[Value], kind: &str) -> Option<DateParts> {
    events
        .iter()
        .find(|event| event.get("kind").and_then(Value::as_str) == Some(kind))
        .and_then(|event| event.get("date"))
        .and_then(parse_date)
}

fn parse_date(value: &Value) -> Option<DateParts> {
    let from = value.get("from")?;
    let year = i32::try_from(from.get("year")?.as_i64()?).ok()?;
    let month = from
        .get("month")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok());
    let day = from
        .get("day")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok());
    let approximate = value
        .get("qualifier")
        .and_then(Value::as_str)
        .is_some_and(|qualifier| qualifier != "exact");
    Some(DateParts {
        year,
        month,
        day,
        approximate,
    })
}

fn format_date(date: DateParts) -> String {
    match (date.month, date.day) {
        (Some(month), Some(day)) => format!("{:04}-{month:02}-{day:02}", date.year),
        (Some(month), None) => format!("{:04}-{month:02}", date.year),
        _ => format!("{:04}", date.year),
    }
}

fn raw_years(birth: DateParts, death: DateParts) -> i32 {
    let mut years = death.year - birth.year;
    if let (Some(birth_month), Some(death_month)) = (birth.month, death.month)
        && (death_month < birth_month
            || (death_month == birth_month
                && matches!((birth.day, death.day), (Some(birth_day), Some(death_day)) if death_day < birth_day)))
    {
        years -= 1;
    }
    years
}

fn age_in_days(birth: DateParts, death: DateParts) -> Option<i64> {
    let birth = NaiveDate::from_ymd_opt(birth.year, birth.month?, birth.day?)?;
    let death = NaiveDate::from_ymd_opt(death.year, death.month?, death.day?)?;
    Some(death.signed_duration_since(birth).num_days())
}

fn rpc_result(id: &Value, result: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: &Value, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message.into()},
    })
}
