//! Shared strict INI syntax used by Ini::parse and host configuration.
use scr_runtime::{NativeError, NativeResult};
use std::collections::BTreeSet;
pub enum Event<'a> {
    Line,
    Section(&'a str),
    Entry(&'a str, &'a str),
}
fn located(_: &str, line: usize, column: usize, message: &str) -> NativeError {
    NativeError::new(
        "IniError",
        format!("{message} at line {line}, column {column}"),
    )
}
/// Values are literal strings; duplicates and control characters are rejected.
/// The visitor can impose schema, allocation budgets and cancellation per line.
pub fn visit(text: &str, mut visit: impl FnMut(Event<'_>) -> NativeResult<()>) -> NativeResult<()> {
    let mut section_names = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for (index, raw) in text.split_inclusive('\n').enumerate() {
        visit(Event::Line)?;
        let raw = if let Some(raw) = raw.strip_suffix('\n') {
            raw.strip_suffix('\r').unwrap_or(raw)
        } else {
            raw
        };
        if let Some((column, _)) = raw
            .chars()
            .enumerate()
            .find(|(_, c)| c.is_control() && *c != '\t')
        {
            return Err(located(
                "Ini",
                index + 1,
                column + 1,
                "invalid control character",
            ));
        }
        let line = raw.trim_matches([' ', '\t']);
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(name) = line.strip_prefix('[') {
            let name = name
                .strip_suffix(']')
                .map(|s| s.trim_matches([' ', '\t']))
                .filter(|s| !s.is_empty() && !s.contains(['[', ']']))
                .ok_or_else(|| located("Ini", index + 1, 1, "invalid section"))?;
            if !section_names.insert(name) {
                return Err(located("Ini", index + 1, 1, "duplicate section"));
            }
            visit(Event::Section(name))?;
            keys.clear();
        } else {
            let (key, value) = line
                .split_once('=')
                .ok_or_else(|| located("Ini", index + 1, 1, "expected key=value"))?;
            let key = key.trim_matches([' ', '\t']);
            if key.is_empty() || !keys.insert(key) {
                return Err(located("Ini", index + 1, 1, "empty or duplicate key"));
            }
            let value = value.trim_matches([' ', '\t']);
            visit(Event::Entry(key, value))?;
        }
    }
    Ok(())
}
