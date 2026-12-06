//! Host-only permission selection/configuration. No script initialization or prompts.
pub(crate) mod audit;
mod config;
pub(crate) mod control;
mod flags;
mod prompt;
pub(crate) use config::Spec;
use config::Value;
pub use flags::Options;
use scr_runtime::permissions::{
    Endpoint, Limits, PathResource, Permission, PermissionManager, Policy, Resource, Rule, Scope,
    SecurityMode,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

pub(crate) const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_RESOURCE_BYTES: usize = 16 * 1024;
pub(crate) const MAX_ENTRIES: usize = 1024;
pub(crate) const MAX_STARTUP_BYTES: usize = scr_web::MAX_WORKER_STARTUP_BYTES;
pub(crate) fn fail(message: &str) -> String {
    format!("permission configuration: {message}")
}

/// Open once, then read only through this descriptor. Renaming/replacing the selected
/// pathname cannot switch the bytes to a different file after opening. This is not
/// an adversarial ancestor-containment or same-inode concurrent-write guarantee.
pub(crate) fn read_document(path: &Path) -> Result<String, String> {
    let file = fs::File::open(path)
        .map_err(|_| fail("selected configuration file is missing or unreadable"))?;
    if !file
        .metadata()
        .map_err(|_| fail("cannot inspect configuration file"))?
        .is_file()
    {
        return Err(fail("configuration must be a regular file"));
    }
    read_document_handle(file)
}
fn read_document_handle(file: impl Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| fail("cannot read configuration file"))?;
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(fail("configuration exceeds 1 MiB"));
    }
    String::from_utf8(bytes).map_err(|_| fail("configuration must be UTF-8"))
}
pub(crate) fn validate_resource(permission: Permission, value: &str) -> Result<(), String> {
    if value.len() > MAX_RESOURCE_BYTES {
        return Err(fail("permission resource exceeds byte limit"));
    }
    if value.is_empty() || value.contains('\0') {
        return Err(fail("permission resource must be nonempty without NUL"));
    }
    match permission {
        Permission::Net => {
            normalize_endpoint(value)?;
        }
        Permission::Env if value.contains('=') => {
            return Err(fail(
                "env resources must be variable names, never assignments",
            ));
        }
        Permission::Db => {
            Resource::database(value).map_err(|_| fail("invalid database registry name"))?;
        }
        Permission::Sys | Permission::Ffi => {
            return Err(fail("this permission does not support scoped resources"));
        }
        _ => {}
    }
    Ok(())
}
fn normalize_endpoint(value: &str) -> Result<String, String> {
    if value
        .chars()
        .any(|c| c.is_control() || matches!(c, '/' | '\\' | '@' | '?' | '#' | '%' | '*'))
    {
        return Err(fail("net resources must be a host or host:port, not a URL"));
    }
    let (host, suffix) = if value.starts_with('[') {
        let end = value
            .find(']')
            .ok_or_else(|| fail("IPv6 resources require brackets"))?;
        (&value[..=end], &value[end + 1..])
    } else if let Some((host, _)) = value.split_once(':') {
        (host, &value[host.len()..])
    } else {
        (value, "")
    };
    let host = url::Host::parse(host).map_err(|_| fail("invalid net hostname or address"))?;
    let normalized = format!("{host}{suffix}");
    Endpoint::parse(&normalized).map_err(|_| fail("invalid net host/port resource"))?;
    Ok(normalized)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LaunchMode {
    Legacy,
    Restricted,
    Unrestricted,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields, rename_all = "snake_case")]
enum PreparedScope {
    All,
    Path { value: PathBuf, tree: bool },
    Endpoint { value: String },
    Environment { name: String },
    Database { name: String },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreparedRule {
    category: String,
    deny: bool,
    scope: PreparedScope,
}
impl PreparedRule {
    fn rule(&self) -> Result<Rule, String> {
        let permission = self
            .category
            .parse::<Permission>()
            .map_err(|_| fail("unknown prepared permission category"))?;
        let scope = match &self.scope {
            PreparedScope::All => Scope::All,
            PreparedScope::Path { value, tree } => {
                let path = PathResource::new(value)
                    .map_err(|_| fail("unsupported or non-normalized permission path"))?;
                if *tree {
                    Scope::Tree(path)
                } else {
                    Scope::Exact(Resource::Path(path))
                }
            }
            PreparedScope::Endpoint { value } => Scope::Endpoint(
                Endpoint::parse(value).map_err(|_| fail("invalid prepared endpoint"))?,
            ),
            PreparedScope::Database { name } => Scope::Exact(
                Resource::database(name).map_err(|_| fail("invalid database registry name"))?,
            ),
            PreparedScope::Environment { name } => Scope::Exact(
                Resource::environment(name)
                    .map_err(|_| fail("unsupported environment name on this host"))?,
            ),
        };
        Rule::new(permission, scope)
            .map_err(|_| fail("permission resource does not match its category"))
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRoot {
    path: PathBuf,
    device: u64,
    inode: u64,
}
fn file_roots(permissions: &scr_runtime::PermissionConfig) -> Result<Vec<FileRoot>, String> {
    permissions
        .filesystem_roots()
        .map(|roots| {
            roots
                .into_iter()
                .map(|root| FileRoot {
                    path: root.path,
                    device: root.device,
                    inode: root.inode,
                })
                .collect()
        })
        .map_err(|_| fail("cannot prepare scoped filesystem roots"))
}
/// Bounded immutable host startup packet. Workers never reopen a policy file.
/// Dynamic prompts and reductions use a separate per-execution control channel.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Prepared {
    #[serde(skip)]
    pub(crate) audit: Option<std::sync::Arc<audit::Sink>>,
    version: u8,
    mode: LaunchMode,
    no_prompt: bool,
    connections: std::collections::BTreeMap<String, config::Connection>,
    shell_opt_in: bool,
    #[serde(deserialize_with = "read_file_roots")]
    file_roots: Vec<FileRoot>,
    // Retain the original directory objects: device/inode checks alone would
    // otherwise permit inode reuse after the supervisor dropped its handles.
    #[serde(skip)]
    filesystem_authority: Option<scr_runtime::PermissionConfig>,
    #[serde(deserialize_with = "read_rules")]
    rules: Vec<PreparedRule>,
}
fn read_file_roots<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<FileRoot>, D::Error> {
    read_entries(deserializer)
}
fn read_rules<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<PreparedRule>, D::Error> {
    read_entries(deserializer)
}
fn read_entries<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    struct Entries<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Entries<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("bounded permission startup entries")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut sequence: A,
        ) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            while let Some(entry) = sequence.next_element::<T>()? {
                if entries.len() >= MAX_ENTRIES {
                    return Err(serde::de::Error::custom("permission startup entry limit"));
                }
                entries.push(entry);
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_seq(Entries(std::marker::PhantomData))
}
impl Prepared {
    pub fn legacy() -> Self {
        Self {
            audit: None,
            version: 3,
            mode: LaunchMode::Legacy,
            no_prompt: true,
            connections: Default::default(),
            shell_opt_in: false,
            file_roots: Vec::new(),
            filesystem_authority: None,
            rules: Vec::new(),
        }
    }
    fn policy(&self) -> Result<Policy, String> {
        if self.version != 3
            || self.connections.len() > MAX_ENTRIES
            || self.rules.len() > MAX_ENTRIES
            || self.file_roots.len() > MAX_ENTRIES
        {
            return Err(fail("invalid startup policy version or rule count"));
        }
        let bindings: Vec<_> = self
            .connections
            .iter()
            .map(|(name, connection)| connection.binding(name))
            .collect();
        scr_runtime::DatabaseBinding::validate_all(&bindings)
            .map_err(|_| fail("invalid startup connection registry"))?;
        if self.mode == LaunchMode::Legacy {
            if !self.rules.is_empty()
                || self.shell_opt_in
                || !self.file_roots.is_empty()
                || !self.connections.is_empty()
            {
                return Err(fail("legacy startup policy cannot contain selective rules"));
            }
            return Ok(Policy::default());
        }
        let mut grants = Vec::new();
        let mut denies = Vec::new();
        for prepared in &self.rules {
            let rule = prepared.rule()?;
            if prepared.deny {
                denies.push(rule);
            } else {
                grants.push(rule);
            }
        }
        Policy::new(
            if self.mode == LaunchMode::Unrestricted {
                SecurityMode::Unrestricted
            } else {
                SecurityMode::Restricted
            },
            grants,
            denies,
            Limits::default(),
        )
        .map_err(|_| fail("conflicting, unsupported or over-budget permission rules"))
    }
    /// Only the parent CLI host owns a terminal. Worker apply() never
    /// opens a terminal; the host installs per-execution control separately.
    pub(crate) fn install_terminal_prompt(
        &self,
        options: &mut scr_runtime::RuntimeOptions,
        script: &Path,
    ) {
        prompt::install(options, script, self.no_prompt);
    }
    pub fn apply(&self, options: &mut scr_runtime::RuntimeOptions) -> Result<(), String> {
        let policy = self.policy()?;
        if let Some(audit) = &self.audit {
            options.context.permissions = options
                .context
                .permissions
                .clone()
                .with_audit_service(audit.clone());
        }
        options.context.permissions = options.context.permissions.clone().without_prompt_service();
        if self.mode == LaunchMode::Legacy {
            return Ok(());
        }
        let snapshot = options
            .context
            .permissions
            .manager()
            .snapshot()
            .map_err(|_| fail("host permission state unavailable"))?;
        if snapshot.generation != 0 {
            return Err(fail(
                "startup policy cannot replace an execution with changed authority",
            ));
        }
        let manager = PermissionManager::new(policy, snapshot.host_ceiling)
            .map_err(|_| fail("permission rules exceed immutable host limits"))?;
        let permissions = options.context.permissions.with_manager(manager);
        let installed_roots = file_roots(&permissions)?;
        // An embedding ceiling may introduce additional host-owned anchors. Every
        // selected root must still match the identity captured by the supervisor.
        if self
            .file_roots
            .iter()
            .any(|root| !installed_roots.contains(root))
        {
            return Err(fail(
                "scoped filesystem root changed since host policy selection",
            ));
        }
        options.context.permissions = permissions;
        options.context.database_bindings = self
            .connections
            .iter()
            .map(|(name, connection)| connection.binding(name))
            .collect();
        for binding in &options.context.database_bindings {
            if !binding.password.is_empty() {
                options
                    .context
                    .redacted_values
                    .push(binding.password.clone());
            }
        }
        if self.shell_opt_in {
            options
                .context
                .permissions
                .allow_legacy("process.shell")
                .map_err(|_| fail("cannot configure shell host switch"))?;
        }
        Ok(())
    }
    pub(crate) fn filesystem_authority(&self) -> Option<scr_runtime::PermissionConfig> {
        self.filesystem_authority.clone()
    }
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.policy()?;
        struct Bounded(Vec<u8>);
        impl Write for Bounded {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if self.0.len().saturating_add(bytes.len()) > MAX_STARTUP_BYTES {
                    return Err(std::io::Error::other("permission startup payload limit"));
                }
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut output = Bounded(Vec::new());
        serde_json::to_writer(&mut output, self)
            .map_err(|_| fail("permission startup payload exceeds limit"))?;
        Ok(output.0)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.is_empty() || bytes.len() > MAX_STARTUP_BYTES {
            return Err(fail("missing or oversized startup permission policy"));
        }
        let prepared: Self =
            serde_json::from_slice(bytes).map_err(|_| fail("invalid startup permission policy"))?;
        prepared.policy()?;
        Ok(prepared)
    }
    fn push(
        &mut self,
        permission: Permission,
        deny: bool,
        scope: PreparedScope,
    ) -> Result<(), String> {
        if self.rules.len() >= MAX_ENTRIES {
            return Err(fail("permission rule count exceeded"));
        }
        let rule = PreparedRule {
            category: permission.to_string(),
            deny,
            scope,
        };
        rule.rule()?;
        self.rules.push(rule);
        Ok(())
    }
}

impl Options {
    pub(crate) fn prepare(&self, cwd: &Path) -> Result<Prepared, String> {
        if !cwd.is_absolute() {
            return Err(fail("invocation working directory must be absolute"));
        }
        // A selected file is parsed once for executable authority; ordinary package
        // integrity checks may separately parse manifests, never applying their grants.
        let selected = self
            .policy
            .as_ref()
            .map(|p| {
                let path = cwd.join(p);
                let spec = crate::packages::selected_permissions(&path)?;
                Ok::<_, String>((
                    spec.unwrap_or_default(),
                    path.parent().unwrap_or(cwd).to_owned(),
                ))
            })
            .transpose()?;
        let has_selected_rules = selected.as_ref().is_some_and(|(spec, _)| spec.has_rules());
        let unrestricted =
            self.unrestricted || selected.as_ref().is_some_and(|(spec, _)| !spec.enabled);
        if unrestricted && (!self.rules.is_empty() || has_selected_rules) {
            return Err(fail(
                "unrestricted mode conflicts with selected policy or CLI allow/deny rules",
            ));
        }
        if !self.active() {
            let mut prepared = Prepared::legacy();
            prepared.no_prompt = self.no_prompt;
            prepared.audit = self
                .audit
                .map(|format| audit::Sink::open(format, self.audit_output.as_deref()))
                .transpose()?;
            return Ok(prepared);
        }
        let mut prepared = Prepared {
            audit: None,
            version: 3,
            mode: if unrestricted {
                LaunchMode::Unrestricted
            } else {
                LaunchMode::Restricted
            },
            no_prompt: self.no_prompt,
            connections: Default::default(),
            shell_opt_in: unrestricted,
            file_roots: Vec::new(),
            filesystem_authority: None,
            rules: Vec::new(),
        };
        if let Some((spec, base)) = selected {
            spec.validate()?;
            prepared.connections = spec.connections.clone();
            // Resolve trusted filesystem inputs once against the selected policy,
            // before serializing immutable connection identities to workers.
            for connection in prepared.connections.values_mut() {
                if let Some(path) = connection.dsn.strip_prefix("sqlite:") {
                    if path != ":memory:" && !Path::new(path).is_absolute() {
                        connection.dsn = format!(
                            "sqlite:{}",
                            base.join(path)
                                .to_str()
                                .ok_or_else(|| fail("connection path is not UTF-8"))?
                        );
                    }
                }
                if let Some(config::ConnectionOption::Text(path)) =
                    connection.options.get_mut("tlsCaFile")
                {
                    if !Path::new(path).is_absolute() {
                        *path = base
                            .join(&*path)
                            .to_str()
                            .ok_or_else(|| fail("connection path is not UTF-8"))?
                            .to_owned();
                    }
                }
            }
            for (entries, denying) in [(spec.entries(), false), (spec.deny.entries(), true)] {
                for (permission, value) in entries {
                    let Some(value) = value else {
                        continue;
                    };
                    match value {
                        Value::Bool(value) => {
                            if denying && !value {
                                continue;
                            }
                            let deny = denying || !value;
                            prepared.push(permission, deny, PreparedScope::All)?;
                            if permission == Permission::Run && !deny {
                                prepared.shell_opt_in = true;
                            }
                        }
                        Value::Resources(resources) => {
                            for resource in resources {
                                prepared.push(
                                    permission,
                                    denying,
                                    compile_scope(permission, resource, &base)?,
                                )?;
                            }
                        }
                    }
                }
            }
        }
        for rule in &self.rules {
            if let Some(resources) = &rule.resources {
                for resource in resources {
                    prepared.push(
                        rule.permission,
                        rule.deny,
                        compile_scope(rule.permission, resource, cwd)?,
                    )?;
                }
            } else {
                prepared.push(rule.permission, rule.deny, PreparedScope::All)?;
                if rule.permission == Permission::Run && !rule.deny {
                    prepared.shell_opt_in = true;
                }
            }
        }
        for rule in &prepared.rules {
            if !rule.deny {
                if let PreparedScope::Database { name } = &rule.scope {
                    if !prepared.connections.contains_key(name) {
                        return Err(fail(
                            "named db grant requires a selected trusted connection registry binding",
                        ));
                    }
                }
            }
        }
        let policy = prepared.policy()?;
        let manager = PermissionManager::new(policy, Policy::unrestricted())
            .map_err(|_| fail("invalid filesystem startup policy"))?;
        let authority = scr_runtime::PermissionConfig::from_manager(manager);
        prepared.file_roots = file_roots(&authority)?;
        prepared.filesystem_authority = Some(authority);
        prepared.encode()?;
        prepared.audit = self
            .audit
            .map(|format| audit::Sink::open(format, self.audit_output.as_deref()))
            .transpose()?;
        Ok(prepared)
    }
}
fn compile_scope(
    permission: Permission,
    resource: &str,
    base: &Path,
) -> Result<PreparedScope, String> {
    validate_resource(permission, resource)?;
    match permission {
        Permission::Read | Permission::Write => {
            let requested = base.join(resource);
            let (value, exists) = resolve_scope(&requested)?;
            let explicit_tree = resource.ends_with(std::path::MAIN_SEPARATOR)
                || cfg!(windows) && resource.ends_with('/');
            let tree = if exists {
                let metadata =
                    fs::metadata(&value).map_err(|_| fail("cannot inspect permission scope"))?;
                if explicit_tree && !metadata.is_dir() {
                    return Err(fail("directory permission scope refers to a file"));
                }
                if !metadata.is_dir() && !metadata.is_file() {
                    return Err(fail("permission scope must refer to a file or directory"));
                }
                metadata.is_dir()
            } else {
                explicit_tree
            };
            PathResource::new(&value)
                .map_err(|_| fail("unsupported or non-normalized permission path"))?;
            Ok(PreparedScope::Path { value, tree })
        }
        Permission::Net => Ok(PreparedScope::Endpoint {
            value: normalize_endpoint(resource)?,
        }),
        Permission::Env => {
            let Resource::Environment(name) = Resource::environment(resource)
                .map_err(|_| fail("unsupported environment name on this host"))?
            else {
                unreachable!()
            };
            Ok(PreparedScope::Environment { name })
        }
        Permission::Run => Err(fail(
            "scoped run rules require a reviewed executable launch adapter; use broad run only for explicitly trusted commands",
        )),
        Permission::Db => Ok(PreparedScope::Database {
            name: resource.into(),
        }),
        _ => Err(fail("unsupported scoped permission category")),
    }
}
fn resolve_scope(path: &Path) -> Result<(PathBuf, bool), String> {
    let mut ancestor = path.to_owned();
    let mut suffix = Vec::new();
    loop {
        match fs::canonicalize(&ancestor) {
            Ok(mut canonical) => {
                let exists = suffix.is_empty();
                for component in suffix.iter().rev() {
                    canonical.push(component);
                }
                return Ok((canonical, exists));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let component = ancestor
                    .components()
                    .next_back()
                    .ok_or_else(|| fail("permission path has no existing ancestor"))?;
                let Component::Normal(name) = component else {
                    return Err(fail(
                        "cannot normalize a missing path through parent traversal",
                    ));
                };
                suffix.push(name.to_owned());
                if !ancestor.pop() {
                    return Err(fail("permission path has no existing ancestor"));
                }
            }
            Err(_) => return Err(fail("cannot resolve permission path")),
        }
    }
}

#[cfg(test)]
mod tests;
