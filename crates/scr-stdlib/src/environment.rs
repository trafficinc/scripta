use scr_runtime::{
    MapKey, NativeError, NativeFunction, NativeResult, NativeSignature, NativeType, Runtime, Value,
};
use std::ffi::{OsStr, OsString};

pub(crate) fn name(name: &str) -> NativeResult<()> {
    if name.is_empty() || name.contains(['=', '\0']) {
        return Err(NativeError::type_error(
            "environment name must be nonempty and contain neither '=' nor NUL",
        ));
    }
    Ok(())
}
pub(crate) fn value(value: &str) -> NativeResult<()> {
    if value.contains('\0') {
        return Err(NativeError::type_error("environment value contains NUL"));
    }
    Ok(())
}
pub(crate) fn key(
    environment: &std::collections::BTreeMap<OsString, OsString>,
    name: &str,
) -> OsString {
    #[cfg(windows)]
    if let Some(key) = environment.keys().find(|key| {
        key.to_str()
            .is_some_and(|key| key.eq_ignore_ascii_case(name))
    }) {
        return key.clone();
    }
    #[cfg(not(windows))]
    let _ = environment;
    OsString::from(name)
}
pub(crate) fn text(value: &OsStr) -> NativeResult<String> {
    value.to_str().map(str::to_owned).ok_or_else(|| {
        NativeError::new(
            "EncodingError",
            "environment or CLI value is not valid UTF-8",
        )
    })
}
pub(crate) fn register(runtime: &mut Runtime) -> NativeResult<()> {
    for (method, params, returns) in [
        (
            "get",
            vec![NativeType::String],
            NativeType::OneOf(vec![NativeType::String, NativeType::Null]),
        ),
        ("has", vec![NativeType::String], NativeType::Bool),
        (
            "set",
            vec![NativeType::String, NativeType::String],
            NativeType::Null,
        ),
        ("remove", vec![NativeType::String], NativeType::Null),
        ("all", vec![], NativeType::Map),
    ] {
        runtime.register(
            format!("Env::{method}"),
            NativeFunction::new(
                NativeSignature::new(params, returns),
                move |context, args| {
                    context.check_cancelled()?;
                    if method == "all" {
                        context
                            .permissions
                            .require_host_switch("environment.read")?;
                        let broad = context.permissions.require("environment.read").is_ok();
                        let mut entries = Vec::new();
                        let mut bytes = std::mem::size_of::<Value>();
                        crate::bytes::budget(context, bytes)?;
                        for (key, value) in context.environment.iter() {
                            context.check_cancelled()?;
                            let Some(name) = key.to_str() else {
                                if broad {
                                    return Err(NativeError::new(
                                        "EncodingError",
                                        "environment name is not UTF-8",
                                    ));
                                }
                                continue;
                            };
                            let allowed = context.permissions.require("environment.read").is_ok()
                                || scr_runtime::permissions::Resource::environment(name)
                                    .ok()
                                    .is_some_and(|resource| {
                                        context
                                            .permissions
                                            .require_resource("environment.read", &resource)
                                            .is_ok()
                                    });
                            if !allowed {
                                continue;
                            }
                            let value = value.to_str().ok_or_else(|| {
                                NativeError::new("EncodingError", "environment value is not UTF-8")
                            })?;
                            bytes = bytes
                                .checked_add(name.len())
                                .and_then(|n| n.checked_add(value.len()))
                                .and_then(|n| {
                                    n.checked_add(
                                        MapKey::LOGICAL_BYTES + std::mem::size_of::<Value>(),
                                    )
                                })
                                .ok_or_else(|| {
                                    NativeError::new(
                                        "ResourceLimitError",
                                        "environment result size overflow",
                                    )
                                })?;
                            if context.max_value_bytes.is_some_and(|limit| bytes > limit) {
                                return Err(NativeError::new(
                                    "ResourceLimitError",
                                    "environment result exceeds value byte limit",
                                ));
                            }
                            entries
                                .push((MapKey::String(name.into()), Value::String(value.into())));
                        }
                        entries.sort_by(|left, right| match (&left.0, &right.0) {
                            (MapKey::String(a), MapKey::String(b)) => a.cmp(b),
                            _ => std::cmp::Ordering::Equal,
                        });
                        return Ok(Value::map(entries));
                    }
                    let Some(Value::String(variable)) = args.first() else {
                        return Err(NativeError::type_error("environment name must be a string"));
                    };
                    name(variable)?;
                    let capability = if matches!(method, "set" | "remove") {
                        "environment.write"
                    } else {
                        "environment.read"
                    };
                    if context.permissions.require(capability).is_err() {
                        let resource =
                            scr_runtime::permissions::Resource::environment(variable.as_str())?;
                        context
                            .permissions
                            .require_resource(capability, &resource)?;
                    }
                    let key = key(context.environment, variable);
                    match method {
                        "get" => context
                            .environment
                            .get(&key)
                            .map_or(Ok(Value::Null), |value| text(value).map(Value::String)),
                        "has" => Ok(Value::Bool(context.environment.contains_key(&key))),
                        "remove" => {
                            context.environment.remove(&key);
                            Ok(Value::Null)
                        }
                        "set" => {
                            let Some(Value::String(contents)) = args.get(1) else {
                                return Err(NativeError::type_error(
                                    "environment value must be a string",
                                ));
                            };
                            value(contents)?;
                            context.environment.insert(key, contents.into());
                            Ok(Value::Null)
                        }
                        _ => Err(NativeError::new(
                            "NativeError",
                            "unknown environment operation",
                        )),
                    }
                },
            ),
        )?;
    }
    Ok(())
}

/// OS-string snapshots retain legacy behavior only under whole-category authority.
pub(crate) fn allowed(
    permissions: &scr_runtime::PermissionConfig,
    capability: &str,
    name: &OsStr,
) -> bool {
    permissions.require(capability).is_ok()
        || name
            .to_str()
            .and_then(|name| scr_runtime::permissions::Resource::environment(name).ok())
            .is_some_and(|resource| permissions.require_resource(capability, &resource).is_ok())
}
