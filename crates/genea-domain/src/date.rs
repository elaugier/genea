//! Genealogical dates.
//!
//! Dates are not `chrono::Date`. A source may say "vers 1780", "avant 1812",
//! "entre 1840 et 1845" or "12 mai 1900 (date incertaine)". Inventing
//! precision would corrupt the evidence. This module keeps a structured,
//! sortable lower/upper date plus the original wording.

use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::error::DomainError;

/// Qualification of the relationship between the stated dates and reality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateQualifier {
    /// The date is stated as such by the source.
    Exact,
    /// Approximate ("about", "circa").
    About,
    /// The event happened before the stated date.
    Before,
    /// The event happened after the stated date.
    After,
    /// The event happened between `from` and `to` (inclusive).
    Between,
}

impl DateQualifier {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::About => "about",
            Self::Before => "before",
            Self::After => "after",
            Self::Between => "between",
        }
    }
}

/// A calendar date with optional month and day precision.
///
/// Deserialisation goes through [`CalendarDate::validate`], so an impossible
/// date cannot enter through JSON (imports, proposals, stored payloads).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "CalendarDateRepr")]
pub struct CalendarDate {
    pub year: i32,
    pub month: Option<u8>,
    pub day: Option<u8>,
}

#[derive(Deserialize)]
struct CalendarDateRepr {
    year: i32,
    #[serde(default)]
    month: Option<u8>,
    #[serde(default)]
    day: Option<u8>,
}

impl TryFrom<CalendarDateRepr> for CalendarDate {
    type Error = DomainError;

    fn try_from(repr: CalendarDateRepr) -> Result<Self, Self::Error> {
        Self::new(repr.year, repr.month, repr.day)
    }
}

impl CalendarDate {
    pub fn new(year: i32, month: Option<u8>, day: Option<u8>) -> Result<Self, DomainError> {
        let date = Self { year, month, day };
        date.validate()?;
        Ok(date)
    }

    /// Validates ranges and impossible days (including leap years).
    pub fn validate(&self) -> Result<(), DomainError> {
        if !(1..=9999).contains(&self.year) {
            return Err(DomainError::invalid_date(format!(
                "l'année {} est hors de 1..=9999",
                self.year
            )));
        }
        if self.day.is_some() && self.month.is_none() {
            return Err(DomainError::invalid_date(
                "un jour ne peut pas être donné sans mois",
            ));
        }
        if let Some(month) = self.month {
            if !(1..=12).contains(&month) {
                return Err(DomainError::invalid_date(format!(
                    "le mois {month} est hors de 1..=12"
                )));
            }
            if let Some(day) = self.day {
                let max = days_in_month(self.year, month);
                if day == 0 || day > max {
                    return Err(DomainError::invalid_date(format!(
                        "le jour {day} est invalide pour {}-{month:02}",
                        self.year
                    )));
                }
                // Cross-check with chrono (also covers calendar rules).
                if NaiveDate::from_ymd_opt(self.year, u32::from(month), u32::from(day)).is_none() {
                    return Err(DomainError::invalid_date(format!(
                        "{}-{month:02}-{day:02} n'est pas une date du calendrier",
                        self.year
                    )));
                }
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn sort_key(self) -> String {
        format!(
            "{:04}-{:02}-{:02}",
            self.year,
            self.month.unwrap_or(0),
            self.day.unwrap_or(0)
        )
    }
}

impl fmt::Display for CalendarDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}", self.year)?;
        if let Some(month) = self.month {
            write!(f, "-{month:02}")?;
        }
        if let Some(day) = self.day {
            write!(f, "-{day:02}")?;
        }
        Ok(())
    }
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// A genealogical date or date interval.
///
/// `from` is always present. `to` is only present for `Between`. The
/// qualifier describes how the interval relates to the asserted fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "GenealogicalDateRepr")]
pub struct GenealogicalDate {
    pub from: CalendarDate,
    pub to: Option<CalendarDate>,
    pub qualifier: DateQualifier,
    /// Wording as found in the source, when available.
    pub original: Option<String>,
}

#[derive(Deserialize)]
struct GenealogicalDateRepr {
    from: CalendarDate,
    #[serde(default)]
    to: Option<CalendarDate>,
    qualifier: DateQualifier,
    #[serde(default)]
    original: Option<String>,
}

impl TryFrom<GenealogicalDateRepr> for GenealogicalDate {
    type Error = DomainError;

    fn try_from(repr: GenealogicalDateRepr) -> Result<Self, Self::Error> {
        let date = Self {
            from: repr.from,
            to: repr.to,
            qualifier: repr.qualifier,
            original: repr.original,
        };
        date.validate()?;
        Ok(date)
    }
}

impl GenealogicalDate {
    /// The single validation of a date as a whole: both bounds are calendar
    /// dates, an upper bound exists exactly for `Between`, and the interval
    /// is ordered. Events, relationships and deserialisation all use it.
    pub fn validate(&self) -> Result<(), DomainError> {
        self.from.validate()?;
        match (self.qualifier, self.to) {
            (DateQualifier::Between, Some(to)) => {
                to.validate()?;
                if self.from > to {
                    return Err(DomainError::invalid_date(
                        "le début d'un intervalle ne doit pas être après sa fin",
                    ));
                }
                Ok(())
            }
            (DateQualifier::Between, None) => Err(DomainError::invalid_date(
                "un intervalle nécessite une borne supérieure",
            )),
            (_, Some(_)) => Err(DomainError::invalid_date(
                "seul un intervalle peut avoir une borne supérieure",
            )),
            (_, None) => Ok(()),
        }
    }

    pub fn exact(date: CalendarDate) -> Result<Self, DomainError> {
        date.validate()?;
        Ok(Self {
            from: date,
            to: None,
            qualifier: DateQualifier::Exact,
            original: None,
        })
    }

    pub fn about(date: CalendarDate) -> Result<Self, DomainError> {
        date.validate()?;
        Ok(Self {
            from: date,
            to: None,
            qualifier: DateQualifier::About,
            original: None,
        })
    }

    pub fn between(from: CalendarDate, to: CalendarDate) -> Result<Self, DomainError> {
        from.validate()?;
        to.validate()?;
        if from > to {
            return Err(DomainError::invalid_date(
                "le début d'un intervalle ne doit pas être après sa fin",
            ));
        }
        Ok(Self {
            from,
            to: Some(to),
            qualifier: DateQualifier::Between,
            original: None,
        })
    }

    #[must_use]
    pub fn with_original(mut self, original: impl Into<String>) -> Self {
        self.original = Some(original.into());
        self
    }

    /// Stable key used for chronological sorting. Missing month/day sort
    /// before known values inside the same year/month.
    #[must_use]
    pub fn sort_key(&self) -> String {
        self.from.sort_key()
    }

    /// Parses a human-entered date.
    ///
    /// Supported forms (French and English words):
    /// `1900`, `05/1900`, `12/05/1900`, `1900-05-12`, `1900-05`,
    /// `vers 1900`, `about 1900`, `~1900`, `avant 1900`, `before 1900`,
    /// `après 1900`, `after 1900`, `entre 1900 et 1910`,
    /// `between 1900 and 1910`, `1900..1910`.
    pub fn parse(input: &str) -> Result<Self, DomainError> {
        let original = input.trim();
        if original.is_empty() {
            return Err(DomainError::invalid_date("la date est vide"));
        }
        let lowered = original.to_lowercase();

        let (qualifier, body) = if let Some(rest) =
            strip_prefix_any(&lowered, &["vers ", "about ", "circa ", "c. ", "~", "~ "])
        {
            (DateQualifier::About, rest)
        } else if let Some(rest) = strip_prefix_any(&lowered, &["avant ", "before "]) {
            (DateQualifier::Before, rest)
        } else if let Some(rest) = strip_prefix_any(&lowered, &["après ", "apres ", "after "]) {
            (DateQualifier::After, rest)
        } else if let Some(rest) = strip_prefix_any(&lowered, &["entre ", "between "]) {
            let (start, end) = split_range(rest).ok_or_else(|| {
                DomainError::invalid_date(
                    "un intervalle nécessite deux dates, par exemple 'entre 1900 et 1910'",
                )
            })?;
            let from = parse_calendar_date(without_uncertainty(start))?;
            let to = parse_calendar_date(without_uncertainty(end))?;
            return Self::between(from, to).map(|date| date.with_original(original));
        } else if let Some((start, end)) = split_range(&lowered) {
            let from = parse_calendar_date(without_uncertainty(start))?;
            let to = parse_calendar_date(without_uncertainty(end))?;
            return Self::between(from, to).map(|date| date.with_original(original));
        } else {
            (DateQualifier::Exact, lowered.as_str())
        };

        let body = body.trim();
        if body.is_empty() {
            return Err(DomainError::invalid_date(
                "la date manque après le qualificatif",
            ));
        }
        let approximate = body.ends_with('?');
        let body = body.trim_end_matches('?').trim();
        let date = parse_calendar_date(body)?;
        let qualifier = if approximate && qualifier == DateQualifier::Exact {
            DateQualifier::About
        } else {
            qualifier
        };
        Ok(Self {
            from: date,
            to: None,
            qualifier,
            original: Some(original.to_owned()),
        })
    }
}

/// An interval is already an expression of uncertainty: a `?` on one of its
/// bounds is accepted and kept only in the original wording.
fn without_uncertainty(bound: &str) -> &str {
    bound.trim().trim_end_matches('?').trim()
}

fn strip_prefix_any<'a>(input: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes
        .iter()
        .find_map(|prefix| input.strip_prefix(prefix))
}

fn split_range(input: &str) -> Option<(&str, &str)> {
    if let Some((start, end)) = input.split_once("..") {
        return Some((start.trim(), end.trim()));
    }
    for separator in [" et ", " and ", "–", "—"] {
        if let Some((start, end)) = input.split_once(separator) {
            return Some((start.trim(), end.trim()));
        }
    }
    None
}

fn parse_calendar_date(input: &str) -> Result<CalendarDate, DomainError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(DomainError::invalid_date("composant de date vide"));
    }

    if input.contains('/') {
        let parts = input
            .split('/')
            .map(|part| part.trim().parse::<i32>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| DomainError::invalid_date(format!("date invalide '{input}'")))?;
        // `12/05/90` is ambiguous (1890? 1990?) and must not silently become
        // the year 90: a slash date needs an unabbreviated year.
        if parts.last().is_some_and(|year| *year < 100) {
            return Err(DomainError::invalid_date(format!(
                "année ambiguë dans '{input}' : écrire l'année complète"
            )));
        }
        return match parts.as_slice() {
            [year] => CalendarDate::new(*year, None, None),
            [month, year] => CalendarDate::new(*year, Some(to_month(*month)?), None),
            [day, month, year] => {
                CalendarDate::new(*year, Some(to_month(*month)?), Some(to_day(*day)?))
            }
            _ => Err(DomainError::invalid_date(format!(
                "date à barres non prise en charge '{input}'"
            ))),
        };
    }

    let parts = input.split('-').collect::<Vec<_>>();
    match parts.as_slice() {
        [year] => CalendarDate::new(parse_year(year)?, None, None),
        [year, month] => CalendarDate::new(
            parse_year(year)?,
            Some(to_month(month.parse().map_err(|_| {
                DomainError::invalid_date(format!("mois invalide dans '{input}'"))
            })?)?),
            None,
        ),
        [year, month, day] => CalendarDate::new(
            parse_year(year)?,
            Some(to_month(month.parse().map_err(|_| {
                DomainError::invalid_date(format!("mois invalide dans '{input}'"))
            })?)?),
            Some(to_day(day.parse().map_err(|_| {
                DomainError::invalid_date(format!("jour invalide dans '{input}'"))
            })?)?),
        ),
        _ => Err(DomainError::invalid_date(format!(
            "format de date non pris en charge '{input}'"
        ))),
    }
}

fn parse_year(input: &str) -> Result<i32, DomainError> {
    input
        .parse::<i32>()
        .map_err(|_| DomainError::invalid_date(format!("année invalide '{input}'")))
}

fn to_month(value: i32) -> Result<u8, DomainError> {
    u8::try_from(value)
        .ok()
        .filter(|month| (1..=12).contains(month))
        .ok_or_else(|| DomainError::invalid_date(format!("mois invalide {value}")))
}

fn to_day(value: i32) -> Result<u8, DomainError> {
    u8::try_from(value)
        .ok()
        .filter(|day| (1..=31).contains(day))
        .ok_or_else(|| DomainError::invalid_date(format!("jour invalide {value}")))
}

impl fmt::Display for GenealogicalDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.qualifier {
            DateQualifier::Exact => write!(f, "{}", self.from),
            DateQualifier::About => write!(f, "vers {}", self.from),
            DateQualifier::Before => write!(f, "avant {}", self.from),
            DateQualifier::After => write!(f, "après {}", self.from),
            DateQualifier::Between => {
                if let Some(to) = self.to {
                    write!(f, "entre {} et {}", self.from, to)
                } else {
                    write!(f, "après {}", self.from)
                }
            }
        }
    }
}

impl FromStr for GenealogicalDate {
    type Err = DomainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_year_month_day() {
        let date = GenealogicalDate::parse("1900-05-12").expect("valid");
        assert_eq!(date.from.year, 1900);
        assert_eq!(date.from.month, Some(5));
        assert_eq!(date.from.day, Some(12));
        assert_eq!(date.qualifier, DateQualifier::Exact);
        assert_eq!(date.to_string(), "1900-05-12");
    }

    #[test]
    fn parses_french_order() {
        let date = GenealogicalDate::parse("12/05/1900").expect("valid");
        assert_eq!(date.from.year, 1900);
        assert_eq!(date.from.month, Some(5));
        assert_eq!(date.from.day, Some(12));
    }

    #[test]
    fn keeps_qualifiers() {
        let about = GenealogicalDate::parse("vers 1780").expect("valid");
        assert_eq!(about.qualifier, DateQualifier::About);
        let before = GenealogicalDate::parse("avant 1780").expect("valid");
        assert_eq!(before.qualifier, DateQualifier::Before);
        let after = GenealogicalDate::parse("after 1780").expect("valid");
        assert_eq!(after.qualifier, DateQualifier::After);
    }

    #[test]
    fn parses_intervals() {
        let date = GenealogicalDate::parse("entre 1900 et 1910").expect("valid");
        assert_eq!(date.qualifier, DateQualifier::Between);
        assert_eq!(date.to.expect("end").year, 1910);
        let date = GenealogicalDate::parse("1900..1910").expect("valid");
        assert_eq!(date.qualifier, DateQualifier::Between);
    }

    #[test]
    fn rejects_impossible_dates() {
        assert!(GenealogicalDate::parse("1900-02-30").is_err());
        assert!(GenealogicalDate::parse("1900-13").is_err());
        assert!(GenealogicalDate::parse("32/05/1900").is_err());
        assert!(GenealogicalDate::parse("entre 1910 et 1900").is_err());
    }

    #[test]
    fn leap_years_are_validated() {
        assert!(GenealogicalDate::parse("1900-02-29").is_err());
        assert!(GenealogicalDate::parse("1904-02-29").is_ok());
        assert!(GenealogicalDate::parse("2000-02-29").is_ok());
    }

    #[test]
    fn preserves_original_wording() {
        let date = GenealogicalDate::parse("vers 1780").expect("valid");
        assert_eq!(date.original.as_deref(), Some("vers 1780"));
    }

    #[test]
    fn validate_covers_both_bounds_and_the_interval_shape() {
        let good = CalendarDate::new(1900, None, None).expect("date");
        let bad = CalendarDate {
            year: 0,
            month: Some(13),
            day: Some(40),
        };
        let date = |from, to, qualifier| GenealogicalDate {
            from,
            to,
            qualifier,
            original: None,
        };
        assert!(
            date(good, Some(bad), DateQualifier::Between)
                .validate()
                .is_err()
        );
        assert!(date(good, None, DateQualifier::Between).validate().is_err());
        assert!(
            date(good, Some(good), DateQualifier::Exact)
                .validate()
                .is_err()
        );
        let later = CalendarDate::new(1910, None, None).expect("date");
        assert!(
            date(later, Some(good), DateQualifier::Between)
                .validate()
                .is_err()
        );
        assert!(
            date(good, Some(later), DateQualifier::Between)
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn deserialisation_refuses_impossible_dates() {
        assert!(serde_json::from_str::<CalendarDate>(r#"{"year":0,"month":13,"day":40}"#).is_err());
        assert!(
            serde_json::from_str::<GenealogicalDate>(
                r#"{"from":{"year":1900,"month":null,"day":null},"to":null,"qualifier":"between","original":null}"#
            )
            .is_err()
        );
        let date = GenealogicalDate::parse("entre 1900 et 1910").expect("date");
        let json = serde_json::to_string(&date).expect("json");
        assert_eq!(
            serde_json::from_str::<GenealogicalDate>(&json).expect("round trip"),
            date
        );
    }

    #[test]
    fn ambiguous_two_digit_years_and_uncertain_intervals() {
        assert!(GenealogicalDate::parse("12/05/90").is_err());
        assert!(GenealogicalDate::parse("12/05/1890").is_ok());
        let date = GenealogicalDate::parse("entre 1900 et 1910?").expect("uncertain interval");
        assert_eq!(date.qualifier, DateQualifier::Between);
        assert_eq!(date.to.expect("upper bound").year, 1910);
        assert_eq!(date.original.as_deref(), Some("entre 1900 et 1910?"));
    }
}
