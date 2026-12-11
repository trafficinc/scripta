//! The language's established strftime dialect over maintained calendar primitives.
use std::fmt::{self, Write};
use time::OffsetDateTime;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn number(w: &mut impl Write, value: i64, width: usize, pad: u8, signed: bool) -> fmt::Result {
    match (pad, signed) {
        (b'-', false) => write!(w, "{value}"),
        (b'-', true) => write!(w, "{value:+}"),
        (b'_', false) => write!(w, "{value:width$}"),
        (b'_', true) => write!(w, "{value:+width$}"),
        (_, false) => write!(w, "{value:0width$}"),
        (_, true) => write!(w, "{value:+0width$}"),
    }
}

fn year(w: &mut impl Write, value: i32, pad: u8) -> fmt::Result {
    let signed = !(0..10_000).contains(&value);
    // Four-digit years are unaffected by a padding override.
    number(w, i64::from(value), 4 + usize::from(signed), pad, signed)
}

fn offset(w: &mut impl Write, seconds: i32, colons: usize) -> fmt::Result {
    let sign = if seconds < 0 { '-' } else { '+' };
    let seconds = seconds.unsigned_abs();
    if colons == 3 {
        return write!(w, "{sign}{:02}", seconds / 3600);
    }
    // Minute-only directives round historical second offsets; %::z is exact.
    let minutes = if colons == 2 {
        seconds / 60
    } else {
        (seconds + 30) / 60
    };
    write!(w, "{sign}{:02}", minutes / 60)?;
    if colons != 0 {
        w.write_char(':')?;
    }
    write!(w, "{:02}", minutes % 60)?;
    if colons == 2 {
        write!(w, ":{:02}", seconds % 60)?;
    }
    Ok(())
}

pub(super) fn write(
    w: &mut impl Write,
    date: OffsetDateTime,
    zone: &str,
    mut format: &str,
) -> fmt::Result {
    while !format.is_empty() {
        let Some(index) = format.find('%') else {
            return w.write_str(format);
        };
        w.write_str(&format[..index])?;
        format = &format[index + 1..];
        let take = |text: &mut &str| -> Result<u8, fmt::Error> {
            let byte = *text.as_bytes().first().ok_or(fmt::Error)?;
            if !byte.is_ascii() {
                return Err(fmt::Error);
            }
            *text = &text[1..];
            Ok(byte)
        };
        let mut spec = take(&mut format)?;
        let pad = if matches!(spec, b'-' | b'_' | b'0') {
            let pad = spec;
            spec = take(&mut format)?;
            Some(pad)
        } else {
            None
        };
        let date_only = date.date();
        let numeric = match spec {
            b'Y' | b'G' => {
                let value = if spec == b'Y' {
                    date.year()
                } else {
                    date_only.to_iso_week_date().0
                };
                year(w, value, pad.unwrap_or(b'0'))?;
                continue;
            }
            // Preserve the established two-digit century representation even
            // for extended years. Other date arithmetic stays in the time crate.
            b'C' => Some((i64::from(date.year().div_euclid(100) as u8), 2, b'0')),
            b'y' => Some((i64::from(date.year().rem_euclid(100)), 2, b'0')),
            b'g' => Some((
                i64::from(date_only.to_iso_week_date().0.rem_euclid(100)),
                2,
                b'0',
            )),
            b'q' => Some((i64::from((u8::from(date.month()) - 1) / 3 + 1), 1, b'-')),
            b'm' => Some((i64::from(u8::from(date.month())), 2, b'0')),
            b'd' | b'e' => Some((
                i64::from(date.day()),
                2,
                if spec == b'e' { b'_' } else { b'0' },
            )),
            b'H' | b'k' => Some((
                i64::from(date.hour()),
                2,
                if spec == b'k' { b'_' } else { b'0' },
            )),
            b'I' | b'l' => Some((
                i64::from((date.hour() + 11) % 12 + 1),
                2,
                if spec == b'l' { b'_' } else { b'0' },
            )),
            b'M' => Some((i64::from(date.minute()), 2, b'0')),
            b'S' => Some((i64::from(date.second()), 2, b'0')),
            b'j' => Some((i64::from(date.ordinal()), 3, b'0')),
            b'U' => Some((i64::from(date_only.sunday_based_week()), 2, b'0')),
            b'W' => Some((i64::from(date_only.monday_based_week()), 2, b'0')),
            b'V' => Some((i64::from(date.iso_week()), 2, b'0')),
            b'w' => Some((i64::from(date.weekday().number_days_from_sunday()), 1, b'-')),
            b'u' => Some((i64::from(date.weekday().number_from_monday()), 1, b'-')),
            b'f' => Some((0, 9, b'0')),
            b's' => Some((date.unix_timestamp(), 9, b'-')),
            _ => None,
        };
        if let Some((value, width, default)) = numeric {
            // Quarter and weekday directives are single digits, regardless of flags.
            let padding = if matches!(spec, b'q' | b'w' | b'u') {
                b'-'
            } else {
                pad.unwrap_or(default)
            };
            if spec == b'C' {
                let value = value as u8;
                if value >= 10 || padding == b'0' {
                    w.write_char(char::from(b'0' + value / 10))?;
                } else if padding == b'_' {
                    w.write_char(' ')?;
                }
                w.write_char(char::from(b'0' + value % 10))?;
            } else {
                number(w, value, width, padding, false)?;
            }
            continue;
        }
        if pad.is_some() {
            return Err(fmt::Error);
        }
        match spec {
            b'a' | b'A' => {
                let name = DAYS[date.weekday().number_days_from_sunday() as usize];
                w.write_str(if spec == b'a' { &name[..3] } else { name })?;
            }
            b'b' | b'B' | b'h' => {
                let name = MONTHS[usize::from(u8::from(date.month()) - 1)];
                w.write_str(if spec == b'B' { name } else { &name[..3] })?;
            }
            b'p' => w.write_str(if date.hour() < 12 { "AM" } else { "PM" })?,
            b'P' => w.write_str(if date.hour() < 12 { "am" } else { "pm" })?,
            b'Z' => w.write_str(zone)?,
            b'z' => offset(w, date.offset().whole_seconds(), 0)?,
            b':' => {
                let mut count = 1;
                while count < 3 && format.starts_with(':') {
                    count += 1;
                    format = &format[1..];
                }
                if count > 3 || take(&mut format)? != b'z' {
                    return Err(fmt::Error);
                }
                offset(w, date.offset().whole_seconds(), count)?;
            }
            b'.' | b'3' | b'6' | b'9' => {
                let dot = spec == b'.';
                if dot {
                    spec = take(&mut format)?;
                }
                let precision = match spec {
                    b'f' if dot => 0,
                    b'3' => 3,
                    b'6' => 6,
                    b'9' => 9,
                    _ => return Err(fmt::Error),
                };
                if precision != 0 {
                    if take(&mut format)? != b'f' {
                        return Err(fmt::Error);
                    }
                    if dot {
                        w.write_char('.')?;
                    }
                    number(w, 0, precision, b'0', false)?;
                }
            }
            b'%' => w.write_char('%')?,
            b'n' => w.write_char('\n')?,
            b't' => w.write_char('\t')?,
            b'+' => {
                write(w, date, zone, "%Y-%m-%dT%H:%M:%S")?;
                offset(w, date.offset().whole_seconds(), 1)?;
            }
            b'D' | b'x' => write(w, date, zone, "%m/%d/%y")?,
            b'F' => write(w, date, zone, "%Y-%m-%d")?,
            b'R' => write(w, date, zone, "%H:%M")?,
            b'T' | b'X' => write(w, date, zone, "%H:%M:%S")?,
            b'r' => write(w, date, zone, "%I:%M:%S %p")?,
            b'v' => write(w, date, zone, "%e-%b-%Y")?,
            b'c' => write(w, date, zone, "%a %b %e %H:%M:%S %Y")?,
            _ => return Err(fmt::Error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_second_offsets_keep_rounding_and_rfc3339_compatibility() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/date-format-compatibility.json"
        ))
        .unwrap();
        for case in fixture["offsets"].as_array().unwrap() {
            let date = OffsetDateTime::from_unix_timestamp(case["timestamp"].as_i64().unwrap())
                .unwrap()
                .to_offset(
                    time::UtcOffset::from_whole_seconds(case["offset"].as_i64().unwrap() as i32)
                        .unwrap(),
                );
            let mut actual = String::new();
            write(
                &mut actual,
                date,
                "unused",
                case["format"].as_str().unwrap(),
            )
            .unwrap();
            assert_eq!(actual, case["expected"].as_str().unwrap(), "{case}");
        }
    }
}
