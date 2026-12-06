//! Script policy inspection and explicit host requests. Normalization is lexical.
use scr_runtime::{
    MapKey, NativeError, NativeFunction, NativeResult, NativeSignature, NativeType, Runtime,
    RuntimeContext, Value,
    permissions::{Endpoint, Permission, Resource, Rule, Scope, SecurityMode, Snapshot},
};
use std::{borrow::Cow, mem::size_of};

fn invalid() -> NativeError {
    NativeError::type_error("invalid or unsupported permission category/resource")
}
fn rule(context: &RuntimeContext<'_>, args: &[Value]) -> NativeResult<Rule> {
    let Value::String(category) = &args[0] else {
        return Err(invalid());
    };
    let permission: Permission = category.parse().map_err(|_| invalid())?;
    let Some(value) = args.get(1) else {
        return Ok(Rule::all(permission));
    };
    let Value::String(value) = value else {
        return Err(invalid());
    };
    if value.is_empty() || value.len() > 16 * 1024 || value.contains('\0') {
        return Err(invalid());
    }
    let scope = match permission {
        Permission::Read | Permission::Write => {
            // Never probe existence/canonicalize while inspecting. A trailing
            // separator explicitly describes a tree, independent of its existence.
            if !context.working_directory.is_absolute() {
                return Err(invalid());
            }
            let path = super::paths::checked_path(value).map_err(|_| invalid())?;
            let path = context.working_directory.join(path);
            let path = scr_runtime::permissions::PathResource::new(path).map_err(|_| invalid())?;
            if value.ends_with('/') || cfg!(windows) && value.ends_with('\\') {
                Scope::Tree(path)
            } else {
                Scope::Exact(Resource::Path(path))
            }
        }
        Permission::Net => {
            if value
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\' | '@' | '?' | '#' | '%' | '*'))
            {
                return Err(invalid());
            }
            let (host, suffix) = if value.starts_with('[') {
                let end = value.find(']').ok_or_else(invalid)?;
                (&value[..=end], &value[end + 1..])
            } else if let Some((host, _)) = value.split_once(':') {
                (host, &value[host.len()..])
            } else {
                (value.as_str(), "")
            };
            let host = url::Host::parse(host).map_err(|_| invalid())?;
            Scope::Endpoint(Endpoint::parse(&format!("{host}{suffix}")).map_err(|_| invalid())?)
        }
        Permission::Env => Scope::Exact(Resource::environment(value).map_err(|_| invalid())?),
        Permission::Db => Scope::Exact(Resource::database(value).map_err(|_| invalid())?),
        Permission::Run | Permission::Sys | Permission::Ffi => return Err(invalid()),
    };
    Rule::new(permission, scope).map_err(|_| invalid())
}
fn mode(context: &RuntimeContext<'_>, snapshot: &Snapshot) -> NativeResult<&'static str> {
    context.check_cancelled()?;
    if snapshot.mode == SecurityMode::Unrestricted {
        return Ok("unrestricted");
    }
    let implicit: Vec<_> = if snapshot.startup_mode == SecurityMode::Unrestricted {
        Permission::ALL
            .into_iter()
            .filter(|p| *p != Permission::Ffi)
            .map(Rule::all)
            .collect()
    } else {
        Vec::new()
    };
    let ceiling = &snapshot.host_ceiling;
    let blocked = |grant: &Rule| {
        snapshot
            .startup_denies
            .iter()
            .chain(&snapshot.revocations)
            .chain(ceiling.denies())
            .any(|deny| deny.covers(grant))
    };
    // Precompute ceiling survivors once rather than nesting a deny scan inside
    // every grant/ceiling pair for large but valid host policies.
    let mut caps = Vec::new();
    if ceiling.mode() != SecurityMode::Unrestricted {
        for cap in ceiling.grants() {
            context.check_cancelled()?;
            if !blocked(cap) {
                caps.push(cap);
            }
        }
    }
    for grant in implicit
        .iter()
        .chain(&snapshot.startup_grants)
        .chain(&snapshot.execution_grants)
    {
        context.check_cancelled()?;
        if !blocked(grant)
            && (ceiling.mode() == SecurityMode::Unrestricted
                || caps.iter().any(|cap| grant.overlaps(cap)))
        {
            return Ok("selective");
        }
    }
    Ok("restricted")
}

struct Output<'a, 'b> {
    context: &'a RuntimeContext<'b>,
    bytes: usize,
}
impl Output<'_, '_> {
    fn add(&mut self, bytes: usize) -> NativeResult<()> {
        super::bytes::grow(self.context, &mut self.bytes, bytes)
    }
    fn text(&mut self, value: &str) -> NativeResult<Value> {
        self.add(size_of::<Value>() + value.len())?;
        Ok(Value::String(value.into()))
    }
    fn map(&mut self, keys: &[&str]) -> NativeResult<()> {
        self.add(
            size_of::<Value>()
                + keys
                    .iter()
                    .map(|key| MapKey::LOGICAL_BYTES + key.len())
                    .sum::<usize>(),
        )
    }
    fn rules<'a>(
        &mut self,
        entries: impl Iterator<Item = (&'a Rule, &'a str)>,
    ) -> NativeResult<Value> {
        self.add(size_of::<Value>())?;
        let mut values = Vec::new();
        for (rule, source) in entries {
            self.context.check_cancelled()?;
            self.map(&["category", "scope", "resource", "source"])?;
            let category = self.text(rule.permission().as_str())?;
            let (scope, resource): (&str, Option<Cow<'_, str>>) = match rule.scope() {
                Scope::All => ("all", None),
                Scope::Tree(path) => (
                    "tree",
                    Some(Cow::Borrowed(path.as_path().to_str().ok_or_else(invalid)?)),
                ),
                Scope::Endpoint(endpoint) => ("endpoint", Some(Cow::Owned(endpoint.to_string()))),
                Scope::Exact(Resource::Path(path)) => (
                    "exact",
                    Some(Cow::Borrowed(path.as_path().to_str().ok_or_else(invalid)?)),
                ),
                Scope::Exact(Resource::Environment(name) | Resource::Database(name)) => {
                    ("exact", Some(Cow::Borrowed(name)))
                }
                Scope::Exact(Resource::Executable(identity)) => (
                    "exact",
                    Some(Cow::Borrowed(
                        identity.path().as_path().to_str().ok_or_else(invalid)?,
                    )),
                ),
                _ => return Err(invalid()),
            };
            let scope = self.text(scope)?;
            let resource = match resource {
                Some(s) => self.text(&s)?,
                None => {
                    self.add(size_of::<Value>())?;
                    Value::Null
                }
            };
            let source = self.text(source)?;
            values.push(map([
                ("category", category),
                ("scope", scope),
                ("resource", resource),
                ("source", source),
            ]));
        }
        Ok(Value::list(values))
    }
}
fn map<const N: usize>(values: [(&str, Value); N]) -> Value {
    Value::map(
        values
            .into_iter()
            .map(|(key, value)| (MapKey::String(key.into()), value))
            .collect(),
    )
}
fn list(context: &RuntimeContext<'_>) -> NativeResult<Value> {
    let snapshot = context.permissions.manager().snapshot()?;
    let mut out = Output { context, bytes: 0 };
    out.map(&["mode", "grants", "denies", "ceiling"])?;
    let mode = out.text(mode(context, &snapshot)?)?;
    let implicit: Vec<_> = if snapshot.startup_mode == SecurityMode::Unrestricted {
        Permission::ALL
            .into_iter()
            .filter(|p| *p != Permission::Ffi)
            .map(Rule::all)
            .collect()
    } else {
        Vec::new()
    };
    let grants = out.rules(
        implicit
            .iter()
            .map(|r| (r, "unrestricted"))
            .chain(snapshot.startup_grants.iter().map(|r| (r, "startup")))
            .chain(snapshot.execution_grants.iter().map(|r| (r, "execution"))),
    )?;
    let denies = out.rules(
        snapshot
            .startup_denies
            .iter()
            .map(|r| (r, "startup"))
            .chain(snapshot.revocations.iter().map(|r| (r, "revoked"))),
    )?;
    out.map(&["mode", "grants", "denies"])?;
    let ceiling_mode = out.text(
        if snapshot.host_ceiling.mode() == SecurityMode::Unrestricted {
            "unrestricted"
        } else {
            "restricted"
        },
    )?;
    let ceiling_grants = out.rules(snapshot.host_ceiling.grants().iter().map(|r| (r, "host")))?;
    let ceiling_denies = out.rules(snapshot.host_ceiling.denies().iter().map(|r| (r, "host")))?;
    Ok(map([
        ("mode", mode),
        ("grants", grants),
        ("denies", denies),
        (
            "ceiling",
            map([
                ("mode", ceiling_mode),
                ("grants", ceiling_grants),
                ("denies", ceiling_denies),
            ]),
        ),
    ]))
}
pub(crate) fn register(runtime: &mut Runtime) -> NativeResult<()> {
    for name in [
        "permission_check",
        "permission_request",
        "permission_revoke",
    ] {
        runtime.register(
            name,
            NativeFunction::new(
                NativeSignature::new(
                    vec![NativeType::String],
                    if name == "permission_revoke" {
                        NativeType::Null
                    } else {
                        NativeType::Bool
                    },
                )
                .with_optional(vec![NativeType::String]),
                move |context, args| {
                    context.check_cancelled()?;
                    let rule = rule(context, args)?;
                    match name {
                        "permission_check" => {
                            Ok(Value::Bool(context.permissions.check_permission(&rule)))
                        }
                        "permission_request" => {
                            Ok(Value::Bool(context.permissions.request_permission(rule)?))
                        }
                        _ => {
                            context.permissions.revoke_permission(rule)?;
                            Ok(Value::Null)
                        }
                    }
                },
            ),
        )?;
    }
    runtime.register(
        "permission_list",
        NativeFunction::new(
            NativeSignature::new(vec![], NativeType::Map),
            |context, _| list(context),
        ),
    )?;
    runtime.register(
        "permission_mode",
        NativeFunction::new(
            NativeSignature::new(vec![], NativeType::String),
            |context, _| {
                context.check_cancelled()?;
                Ok(Value::String(
                    mode(context, &context.permissions.manager().snapshot()?)?.into(),
                ))
            },
        ),
    )
}
