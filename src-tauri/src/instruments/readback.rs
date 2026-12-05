use super::Session;
use serde::Deserialize;
use std::{thread, time::Duration};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Unit {
    Volts,
    Amps,
    Watts,
    Vpp,
    Hz,
    Ohms,
    Seconds,
    Percent,
    Degrees,
    Plain,
}

pub(super) fn clean(raw: &str) -> &str {
    raw.trim_matches(|c: char| c.is_whitespace() || c == '\0' || c == '"')
}

pub(super) fn number(raw: &str) -> Option<f64> {
    clean(raw)
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

pub(super) fn flag(raw: &str) -> Option<bool> {
    match clean(raw).to_ascii_uppercase().as_str() {
        "ON" | "1" | "+1" => Some(true),
        "OFF" | "0" | "+0" => Some(false),
        _ => match number(raw)? {
            0.0 => Some(false),
            1.0 => Some(true),
            _ => None,
        },
    }
}

impl Unit {
    pub(super) fn parse(self, raw: &str) -> Option<f64> {
        if matches!(self, Self::Hz) {
            if let Some(value) = clean(raw).strip_suffix("mHz") {
                return number(value).map(|n| n * 1e-3).filter(|n| n.abs() < 9e37);
            }
        }
        let value = clean(raw).to_uppercase();
        let (bare, suffixes): (f64, &[(&str, f64)]) = match self {
            Self::Volts => (1.0, &[("MV", 1e-3), ("V", 1.0)]),
            Self::Amps => (1.0, &[("MA", 1e-3), ("A", 1.0)]),
            Self::Watts => (1.0, &[("MW", 1e-3), ("W", 1.0)]),
            Self::Vpp => (1.0, &[("MVPP", 1e-3), ("VPP", 1.0)]),
            Self::Hz => (1.0, &[("MHZ", 1e6), ("KHZ", 1e3), ("HZ", 1.0)]),
            Self::Ohms => (1.0, &[("KOHM", 1e3), ("OHM", 1.0), ("KΩ", 1e3), ("Ω", 1.0)]),
            Self::Seconds => (
                1.0,
                &[
                    ("NS", 1e-9),
                    ("US", 1e-6),
                    ("ΜS", 1e-6),
                    ("MS", 1e-3),
                    ("S", 1.0),
                ],
            ),
            Self::Percent => (1.0, &[("PCT", 1.0), ("%", 1.0)]),
            Self::Degrees => (
                180.0 / std::f64::consts::PI,
                &[
                    ("RAD", 180.0 / std::f64::consts::PI),
                    ("DEG", 1.0),
                    ("°", 1.0),
                ],
            ),
            Self::Plain => (1.0, &[]),
        };
        // Try a bare numeric value before the suffixes to retain exponents.
        let result = if let Some(n) = number(&value) {
            n * bare
        } else {
            suffixes.iter().find_map(|(suffix, scale)| {
                number(value.strip_suffix(suffix)?).map(|n| n * scale)
            })?
        };
        if !result.is_finite() || result.abs() >= 9e37 {
            return None;
        }
        if matches!(self, Self::Degrees) {
            return (0.0..=360.001).contains(&result).then(|| result.min(360.0));
        }
        Some(result)
    }

    pub(super) fn suffix(self) -> &'static str {
        match self {
            Self::Volts => "V",
            Self::Amps => "A",
            Self::Watts => "W",
            Self::Vpp => "Vpp",
            Self::Hz => "Hz",
            Self::Ohms => "OHM",
            Self::Seconds => "s",
            Self::Degrees => "DEG",
            Self::Percent | Self::Plain => "",
        }
    }
}

// Retry an invalid complete message, never a transport timeout. After a
// timeout the next message may belong to the earlier query.
pub(super) fn query<T>(
    session: &mut Session,
    command: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<Option<T>, String> {
    if let Some(value) = parse(&session.query(command)?) {
        return Ok(Some(value));
    }
    thread::sleep(Duration::from_millis(50));
    Ok(parse(&session.query(command)?))
}

pub(super) fn required<T>(
    session: &mut Session,
    command: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<T, String> {
    query(session, command, parse)?
        .ok_or_else(|| format!("{command} 回读无效，请确认仪器状态后重试"))
}

pub(super) struct Readback<'a> {
    pub(super) session: &'a mut Session,
    pub(super) unread: Vec<String>,
}

impl<'a> Readback<'a> {
    pub(super) fn new(session: &'a mut Session) -> Self {
        Self {
            session,
            unread: Vec::new(),
        }
    }

    pub(super) fn get<T>(
        &mut self,
        command: &str,
        parse: impl Fn(&str) -> Option<T>,
    ) -> Result<Option<T>, String> {
        let value = query(self.session, command, parse)?;
        if value.is_none() {
            self.unread.push(command.to_string());
        }
        Ok(value)
    }

    pub(super) fn number(&mut self, command: &str, unit: Unit) -> Result<Option<f64>, String> {
        self.get(command, |text| unit.parse(text))
    }
}
