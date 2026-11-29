use crate::{Map, MapKey, Value};

#[cfg(test)]
thread_local! {
    static DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LIST_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Preserve the small scalar validator's working state and dispatch. Only
// collection values reach this helper; unsupported shapes keep the visitor.
#[inline(never)]
pub(super) fn validate_collection(value: &Value) -> Result<(), String> {
    #[cfg(not(test))]
    let enabled = true;
    #[cfg(test)]
    let enabled = !DISABLED.get();
    if enabled {
        if let Value::Map(entries) = value {
            if entries.len() >= 32
                && entries.keys_validated()
                && entries.last().is_some_and(|(_, value)| {
                    matches!(value, Value::Null | Value::Bool(_) | Value::Int(_))
                })
            {
                if let Some(result) = scan(entries) {
                    return result;
                }
            }
        } else if let Value::List(values) = value {
            if values.len() >= 32
                && values.first().is_some_and(|value| {
                    matches!(value, Value::Null | Value::Bool(_) | Value::Int(_))
                })
                && values.last().is_some_and(|value| {
                    matches!(value, Value::Null | Value::Bool(_) | Value::Int(_))
                })
            {
                if let Some(result) = scan_list(values) {
                    return result;
                }
            }
        }
    }
    value.measure(0, None).map(|_| ())
}

// Only depth-zero, unbounded validation enters here. Flat primitives have
// depth one and no payload hooks. Keep the loop out of the common validator.
#[inline(never)]
fn scan(entries: &Map) -> Option<Result<(), String>> {
    // Establish the shape before doing byte arithmetic. A failed admission
    // should pay only for type checks, not a second full accounting pass.
    if !entries
        .iter()
        .all(|(_, value)| matches!(value, Value::Null | Value::Bool(_) | Value::Int(_)))
    {
        return None;
    }
    let mut bytes = entries
        .len()
        .checked_mul(size_of::<Value>())
        .and_then(|values| {
            entries
                .len()
                .checked_mul(MapKey::LOGICAL_BYTES)
                .and_then(|keys| values.checked_add(keys))
        })
        .and_then(|n| n.checked_add(size_of::<Value>()));
    for (key, _) in entries {
        if let MapKey::String(text) = key {
            bytes = bytes.and_then(|n| n.checked_add(text.len()));
        }
    }
    #[cfg(test)]
    HITS.set(HITS.get() + 1);
    Some(
        bytes
            .map(|_| ())
            .ok_or_else(|| "value size overflow".into()),
    )
}

#[cfg(test)]
fn without<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            DISABLED.set(self.0);
        }
    }
    let _restore = Restore(DISABLED.replace(true));
    f()
}

#[cfg(test)]
mod tests;

// Reject unsupported tails early, matching the ordinary visitor direction.
// A complete flat shape has no payload hooks or deeper nodes to visit. Keep
// budget- and depth-sensitive measurement on the ordinary visitor.
#[inline(never)]
fn scan_list(values: &[Value]) -> Option<Result<(), String>> {
    if !values
        .iter()
        .rev()
        .all(|value| matches!(value, Value::Null | Value::Bool(_) | Value::Int(_)))
    {
        return None;
    }
    #[cfg(test)]
    LIST_HITS.set(LIST_HITS.get() + 1);
    Some(
        values
            .len()
            .checked_add(1)
            .and_then(|slots| slots.checked_mul(size_of::<Value>()))
            .map(|_| ())
            .ok_or_else(|| "value size overflow".into()),
    )
}

#[cfg(test)]
mod primitive_list_tests;
