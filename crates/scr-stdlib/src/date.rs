//! Unix seconds with UTC-compatible formatting and bundled timezone rules.
use jiff::{
    Timestamp,
    tz::{TimeZone, TimeZoneDatabase},
};
use scr_runtime::{
    NativeError, NativeFunction, NativeResult, NativeSignature, NativeType, Runtime,
    RuntimeContext, Value,
};
use std::{
    fmt,
    mem::size_of,
    time::{SystemTime, UNIX_EPOCH},
};
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

// Internal logging retains subsecond precision; public Date timestamps use seconds.
pub(crate) fn now_millis() -> NativeResult<i64> {
    let milliseconds = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => i128::try_from(duration.as_millis()).map_err(|_| range())?,
        Err(error) => {
            -i128::try_from(error.duration().as_nanos().div_ceil(1_000_000)).map_err(|_| range())?
        }
    };
    i64::try_from(milliseconds).map_err(|_| range())
}
pub(crate) fn range() -> NativeError {
    NativeError::new("RangeError", "timestamp is outside the supported range")
}
pub(crate) const MIN_TIMESTAMP: i64 = -8_334_601_228_800;
pub(crate) const MAX_TIMESTAMP: i64 = 8_210_266_876_799;

pub(crate) fn timestamp(value: i64) -> NativeResult<OffsetDateTime> {
    if !(MIN_TIMESTAMP..=MAX_TIMESTAMP).contains(&value) {
        return Err(range());
    }
    OffsetDateTime::from_unix_timestamp(value).map_err(|_| range())
}
pub(crate) fn timestamp_millis(value: i64) -> NativeResult<OffsetDateTime> {
    let seconds = value.div_euclid(1000);
    timestamp(seconds)?;
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(value) * 1_000_000).map_err(|_| range())
}

pub(crate) fn log_timestamp(value: i64) -> NativeResult<String> {
    let date = timestamp_millis(value)?;
    let mut output = String::new();
    crate::date_format::write(&mut output, date, "UTC", "%Y-%m-%dT%H:%M:%S")
        .map_err(|_| range())?;
    use fmt::Write;
    write!(&mut output, ".{:03}Z", date.millisecond()).map_err(|_| range())?;
    Ok(output)
}
pub(crate) fn date_error(message: &str) -> NativeError {
    NativeError::new("DateError", message)
}

pub(crate) fn resolve_timezone(name: &str) -> NativeResult<TimeZone> {
    if name.is_empty() || name.len() > 255 || name.contains('\0') {
        return Err(date_error("expected local, UTC, or an IANA timezone name"));
    }
    let zone = if name.eq_ignore_ascii_case("UTC") {
        TimeZone::UTC
    } else if name == "local" {
        TimeZone::try_system().map_err(|_| date_error("could not determine the local timezone"))?
    } else {
        // Always use bundled rules, even if another dependency enables system data.
        TimeZoneDatabase::bundled()
            .get(name)
            .map_err(|_| date_error("unknown IANA timezone name"))?
    };
    if zone.is_unknown() {
        return Err(date_error("could not determine the timezone"));
    }
    Ok(zone)
}

// Count the exact formatted output before allocating it.
struct DateWriter<'a, 'b> {
    context: &'a RuntimeContext<'b>,
    total: usize,
    output: Option<String>,
    error: Option<NativeError>,
}
impl fmt::Write for DateWriter<'_, '_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let checked = self
            .context
            .check_cancelled()
            .and_then(|()| crate::bytes::grow(self.context, &mut self.total, text.len()));
        if let Err(error) = checked {
            self.error = Some(error);
            return Err(fmt::Error);
        }
        if let Some(output) = &mut self.output {
            output.push_str(text);
        }
        Ok(())
    }
}

fn format_date(
    context: &RuntimeContext<'_>,
    value: i64,
    format: &str,
    timezone: Option<&str>,
) -> NativeResult<Value> {
    context.check_cancelled()?;
    let utc = timestamp(value)?;
    struct Validate<'a, 'b>(&'a RuntimeContext<'b>);
    impl fmt::Write for Validate<'_, '_> {
        fn write_str(&mut self, _: &str) -> fmt::Result {
            self.0.check_cancelled().map_err(|_| fmt::Error)
        }
    }
    crate::date_format::write(&mut Validate(context), utc, "UTC", format).map_err(|_| {
        context
            .check_cancelled()
            .err()
            .unwrap_or_else(|| date_error("invalid date format directive"))
    })?;
    let zone;
    let info;
    let (offset, abbreviation) = if timezone.is_none_or(|name| name.eq_ignore_ascii_case("UTC")) {
        (UtcOffset::UTC, "UTC")
    } else {
        zone = resolve_timezone(timezone.unwrap())?;
        let instant = Timestamp::from_second(value).map_err(|_| range())?;
        info = zone.to_offset_info(instant);
        (
            UtcOffset::from_whole_seconds(info.offset().seconds()).map_err(|_| range())?,
            info.abbreviation(),
        )
    };
    let date = utc.to_offset(offset);
    let mut writer = DateWriter {
        context,
        total: size_of::<Value>(),
        output: None,
        error: None,
    };
    crate::bytes::budget(context, writer.total)?;
    crate::date_format::write(&mut writer, date, abbreviation, format).map_err(|_| {
        writer
            .error
            .take()
            .unwrap_or_else(|| date_error("date directive cannot be formatted"))
    })?;
    context.check_cancelled()?;
    let mut output = String::new();
    output
        .try_reserve_exact(writer.total - size_of::<Value>())
        .map_err(|_| crate::bytes::resource("date result allocation failed"))?;
    writer.total = size_of::<Value>();
    writer.output = Some(output);
    crate::date_format::write(&mut writer, date, abbreviation, format).map_err(|_| {
        writer
            .error
            .take()
            .unwrap_or_else(|| date_error("date directive cannot be formatted"))
    })?;
    context.check_cancelled()?;
    Ok(Value::String(writer.output.unwrap()))
}

pub(crate) fn register(runtime: &mut Runtime) -> NativeResult<()> {
    runtime.register(
        "Date::now",
        NativeFunction::new(NativeSignature::new(vec![], NativeType::Int), |_, _| {
            now_millis().map(|milliseconds| Value::Int(milliseconds.div_euclid(1000)))
        }),
    )?;
    runtime.register(
        "Date::format",
        NativeFunction::new(
            NativeSignature::new(
                vec![NativeType::Int, NativeType::String],
                NativeType::String,
            )
            .with_optional(vec![NativeType::String]),
            |context, args| {
                let (Value::Int(value), Value::String(format)) = (&args[0], &args[1]) else {
                    unreachable!()
                };
                let timezone = args.get(2).map(|argument| {
                    let Value::String(name) = argument else {
                        unreachable!()
                    };
                    name.as_str()
                });
                format_date(context, *value, format, timezone)
            },
        ),
    )?;
    runtime.register(
        "Date::parse",
        NativeFunction::new(
            NativeSignature::new(vec![NativeType::String], NativeType::Int),
            |_, args| {
                let [Value::String(value)] = args else {
                    unreachable!()
                };
                let invalid = || {
                    NativeError::new("DateError", "expected RFC 3339 date with explicit timezone")
                };
                // Keep the four-digit RFC 3339 input grammar and reject leap
                // seconds before time's parser can normalize them.
                if value.len() < 20
                    || !value.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                    || !matches!(value.as_bytes()[10], b'T' | b't' | b' ')
                {
                    return Err(invalid());
                }
                if value.as_bytes().get(17..19) == Some(b"60") {
                    // Validate the rest of the input before identifying a leap second.
                    OffsetDateTime::parse(value, &Rfc3339).map_err(|_| invalid())?;
                    return Err(NativeError::new(
                        "DateError",
                        "leap seconds are not supported",
                    ));
                }
                let date = OffsetDateTime::parse(value, &Rfc3339).map_err(|_| invalid())?;
                Ok(Value::Int(date.unix_timestamp()))
            },
        ),
    )?;
    runtime.register(
        "Date::sleep",
        NativeFunction::new(
            NativeSignature::new(vec![NativeType::Int], NativeType::Null),
            crate::sleep_value,
        ),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use scr_runtime::ContextOptions;
    use std::sync::{Arc, atomic::AtomicBool};

    #[test]
    fn log_timestamps_preserve_milliseconds_before_epoch_and_extended_year_signs() {
        for (value, expected) in [
            (-1, "1969-12-31T23:59:59.999Z"),
            (0, "1970-01-01T00:00:00.000Z"),
            (253_402_300_800_001, "+10000-01-01T00:00:00.001Z"),
            (MIN_TIMESTAMP * 1000, "-262143-01-01T00:00:00.000Z"),
            (MAX_TIMESTAMP * 1000 + 999, "+262142-12-31T23:59:59.999Z"),
        ] {
            assert_eq!(log_timestamp(value).unwrap(), expected);
        }
        assert_eq!(
            log_timestamp(MIN_TIMESTAMP * 1000 - 1).unwrap_err().kind,
            "RangeError"
        );
        assert_eq!(
            log_timestamp(MAX_TIMESTAMP * 1000 + 1000).unwrap_err().kind,
            "RangeError"
        );
    }

    #[test]
    fn date_formatting_preflights_exact_budgets_and_checks_native_cancellation() {
        let mut settings = ContextOptions::default();
        let mut input = std::io::empty();
        let mut output = Vec::new();
        let mut error = Vec::new();
        let mut context = RuntimeContext {
            working_directory: &mut settings.working_directory,
            script_path: None,
            cli_arguments: &[],
            environment: &mut settings.environment,
            input: &mut input,
            output: &mut output,
            error: &mut error,
            runtime_identity: None,
            cancellation: None,
            permissions: &settings.permissions,
            call_span: Default::default(),
            max_value_bytes: None,
        };
        for (format, zone, expected) in [
            ("", None, ""),
            ("世界 %Y %Z", None, "世界 1970 UTC"),
            (
                "%Y-%m-%d %H:%M %:z %Z",
                Some("America/New_York"),
                "1969-12-31 19:00 -05:00 EST",
            ),
            (
                "%c%c%c",
                Some("Asia/Tokyo"),
                "Thu Jan  1 09:00:00 1970Thu Jan  1 09:00:00 1970Thu Jan  1 09:00:00 1970",
            ),
        ] {
            let required = size_of::<Value>() + expected.len();
            context.max_value_bytes = Some(required);
            assert_eq!(
                format_date(&context, 0, format, zone).unwrap(),
                Value::String(expected.into())
            );
            context.max_value_bytes = Some(required - 1);
            assert_eq!(
                format_date(&context, 0, format, zone).unwrap_err().kind,
                "ResourceLimitError"
            );
            context.max_value_bytes = Some(required + 1);
            assert_eq!(
                format_date(&context, 0, format, zone).unwrap(),
                Value::String(expected.into())
            );
        }
        context.max_value_bytes = None;
        context.cancellation = Some(Arc::new(AtomicBool::new(true)));
        for zone in [None, Some("UTC"), Some("local"), Some("Asia/Tokyo")] {
            assert_eq!(
                format_date(&context, 0, "%Y", zone).unwrap_err().kind,
                "Interrupted"
            );
        }
        assert!(output.is_empty());
    }
}
