//! Typed native registration and host services, independent of the standard library.
//!
//! ```
//! use scr_runtime::{NativeFunction, NativeSignature, NativeType, Runtime, Value};
//! let mut runtime = Runtime::new();
//! runtime.register("System::platform", NativeFunction::new(
//!     NativeSignature::new(vec![], NativeType::String),
//!     |_, _| Ok(Value::String(std::env::consts::OS.into())),
//! ))?;
//! # Ok::<(), scr_runtime::NativeError>(())
//! ```
use crate::{InvocationContext, InvocationResult, Value};
use scr_diagnostics::Span;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fmt,
    io::{BufRead, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) fn valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
        && !matches!(
            name,
            "echo"
                | "exit"
                | "if"
                | "elseif"
                | "else"
                | "while"
                | "for"
                | "foreach"
                | "as"
                | "function"
                | "const"
                | "class"
                | "private"
                | "readonly"
                | "interface"
                | "implements"
                | "extends"
                | "new"
                | "in"
                | "return"
                | "break"
                | "continue"
                | "switch"
                | "case"
                | "default"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "true"
                | "false"
                | "null"
                | "require"
                | "require_once"
                | "and"
                | "or"
                | "xor"
        )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeError {
    pub kind: String,
    pub message: String,
}
impl NativeError {
    pub fn new(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            message: message.into(),
        }
    }
    pub fn type_error(message: impl Into<String>) -> Self {
        Self::new("TypeError", message)
    }
}
impl fmt::Display for NativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}
impl std::error::Error for NativeError {}
impl From<std::io::Error> for NativeError {
    fn from(error: std::io::Error) -> Self {
        if let Some(native) = error
            .get_ref()
            .and_then(|e| e.downcast_ref::<NativeError>())
        {
            return native.clone();
        }
        Self::new("IoError", error.to_string())
    }
}
impl From<String> for NativeError {
    fn from(message: String) -> Self {
        Self::new("NativeError", message)
    }
}
pub type NativeResult<T = Value> = Result<T, NativeError>;

/// Compatibility facade over execution authority and narrow legacy host switches.
/// Default remains legacy automation until every native adapter is migrated.
/// Clones share manager state; host configuration switches are copied.
#[derive(Clone)]
pub struct PermissionConfig {
    manager: scr_permissions::PermissionManager,
    pub(crate) audit: Option<std::sync::Arc<dyn crate::PermissionAudit>>,
    pub(crate) prompt: Option<std::sync::Arc<crate::permission_prompt::PromptState>>,
    legacy: BTreeSet<&'static str>,
    pub(crate) file_authority: crate::filesystem_access::FileAuthority,
}
impl std::fmt::Debug for PermissionConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PermissionConfig")
            .field("manager", &self.manager)
            .field("legacy", &self.legacy)
            .field("auditing", &self.audit.is_some())
            .finish_non_exhaustive()
    }
}
const LEGACY_AUTOMATION: &[&str] = &[
    "sleep",
    "filesystem.read",
    "filesystem.write",
    "environment.read",
    "environment.write",
    "process.execute",
    "process.inspect",
    "system.inspect",
    "log.write",
    "http.request",
    "network.connect",
    "network.datagram",
    "network.bind",
    "network.listen",
    "cli.prompt",
    "cli.read",
];
impl Default for PermissionConfig {
    fn default() -> Self {
        Self::legacy_automation()
    }
}
impl PermissionConfig {
    /// Temporary explicit migration path. This is permissive trusted automation,
    /// not restricted-by-default execution or an OS sandbox. Shell stays opt-in.
    pub fn legacy_automation() -> Self {
        use scr_permissions::{Limits, Permission, PermissionManager, Policy, Rule};
        let policy = Policy::restricted(
            Permission::ALL
                .into_iter()
                .filter(|p| *p != Permission::Ffi)
                .map(Rule::all),
            [],
            Limits::default(),
        )
        .expect("fixed legacy grants fit policy limits");
        Self::from_manager(
            PermissionManager::new(policy, Policy::unrestricted())
                .expect("fixed legacy grants fit host limits"),
        )
    }
    /// No public sensitive grants; ordinary legacy host input/sleep switches retain
    /// their defaults. Existing unmediated resource operations fail closed.
    pub fn from_manager(manager: scr_permissions::PermissionManager) -> Self {
        Self {
            file_authority: crate::filesystem_access::FileAuthority::prepare(&manager),
            manager,
            prompt: None,
            audit: None,
            legacy: LEGACY_AUTOMATION.iter().copied().collect(),
        }
    }
    /// Deny legacy effects too, preserving the previous empty allowed-set behavior.
    pub fn deny_all() -> Self {
        Self {
            manager: scr_permissions::PermissionManager::default(),
            prompt: None,
            audit: None,
            legacy: BTreeSet::new(),
            file_authority: Default::default(),
        }
    }
    pub fn manager(&self) -> &scr_permissions::PermissionManager {
        &self.manager
    }
    /// Trusted host startup: attach compiled authority while retaining narrow host
    /// switches. The caller must preserve the immutable ceiling in the new manager.
    pub fn with_manager(&self, manager: scr_permissions::PermissionManager) -> Self {
        Self {
            file_authority: crate::filesystem_access::FileAuthority::prepare(&manager),
            manager,
            prompt: None,
            legacy: self.legacy.clone(),
            audit: self.audit.clone(),
        }
    }
    /// Separate execution with an inherited policy snapshot. Worker threads of one
    /// execution should share the manager instead; do not fork to bypass revocation.
    pub fn fork(&self) -> NativeResult<Self> {
        Ok(Self {
            manager: self.manager.fork()?,
            prompt: None,
            legacy: self.legacy.clone(),
            audit: self.audit.clone(),
            file_authority: self.file_authority.clone(),
        })
    }
    /// Trusted host setup only. Enabling a switch never grants manager authority.
    pub fn allow_legacy(&mut self, capability: &str) -> NativeResult<bool> {
        let (name, _) = legacy_capability(capability)
            .ok_or_else(|| NativeError::type_error("unknown native capability"))?;
        Ok(self.legacy.insert(name))
    }
    pub fn deny_legacy(&mut self, capability: &str) -> bool {
        self.legacy.remove(capability)
    }
    pub fn clear_legacy(&mut self) {
        self.legacy.clear();
    }
    pub fn allows_legacy(&self, capability: &str) -> bool {
        self.legacy_category(capability).is_ok_and(|category| {
            category.is_none_or(|p| {
                self.manager
                    .authorize(scr_permissions::Operation::category(p))
                    .is_allowed()
            })
        })
    }
    pub fn allows_resource(&self, capability: &str, resource: &scr_permissions::Resource) -> bool {
        self.legacy_category(capability)
            .ok()
            .flatten()
            .and_then(|p| scr_permissions::Operation::resource(p, resource).ok())
            .is_some_and(|op| self.manager.authorize(op).is_allowed())
    }
    /// Legacy checks require whole-category authority. A scoped grant cannot make
    /// an unmediated operation succeed without knowing its actual resource.
    pub fn require(&self, capability: &str) -> NativeResult<()> {
        let category = self.require_category(capability)?;
        if let Some(category) = category {
            self.authorize_native(category, None, capability)?;
        }
        Ok(())
    }
    /// Database authority is independent of network/filesystem grants. Named
    /// resources must come from a trusted host binding, never a script DSN label.
    pub fn require_database(&self, name: Option<&str>) -> NativeResult<()> {
        let resource = name.map(scr_permissions::Resource::database).transpose()?;
        self.authorize_native(
            scr_permissions::Permission::Db,
            resource.as_ref(),
            "database",
        )
    }
    /// Resource adapters must still bind the decision to the actual OS identity.
    /// Missing authority may consult the explicitly installed trusted host service.
    /// Without one this fails closed; allows_resource is the non-prompting predicate.
    pub fn require_resource(
        &self,
        capability: &str,
        resource: &scr_permissions::Resource,
    ) -> NativeResult<()> {
        let category = self.require_category(capability)?.ok_or_else(|| {
            NativeError::type_error("native capability does not accept a resource")
        })?;
        self.authorize_native(category, Some(resource), capability)
    }
    /// Check only the immutable native host switch before filtering a collection.
    /// This does not authorize any resource; callers must also check every entry.
    pub fn require_host_switch(&self, capability: &str) -> NativeResult<()> {
        self.require_category(capability).map(|_| ())
    }
    fn require_category(
        &self,
        capability: &str,
    ) -> NativeResult<Option<scr_permissions::Permission>> {
        let result = self.legacy_category(capability);
        if result.is_err() {
            if let Some((_, Some(category))) = legacy_capability(capability) {
                self.audit_decision(
                    category,
                    None,
                    capability,
                    scr_permissions::Decision::Denied(scr_permissions::DenialReason::HostCeiling),
                    Some("host_switch"),
                )?;
            }
        }
        result
    }
    fn legacy_category(
        &self,
        capability: &str,
    ) -> NativeResult<Option<scr_permissions::Permission>> {
        let Some((name, category)) = legacy_capability(capability) else {
            return Err(NativeError::new(
                "PermissionError",
                "unknown native capability",
            ));
        };
        if !self.legacy.contains(name) {
            return Err(NativeError::new(
                "PermissionError",
                format!("permission denied: {name}"),
            ));
        }
        Ok(category)
    }
}
fn legacy_capability(
    capability: &str,
) -> Option<(&'static str, Option<scr_permissions::Permission>)> {
    use scr_permissions::Permission::*;
    Some(match capability {
        "filesystem.read" => ("filesystem.read", Some(Read)),
        "filesystem.write" => ("filesystem.write", Some(Write)),
        "environment.read" => ("environment.read", Some(Env)),
        "environment.write" => ("environment.write", Some(Env)),
        "process.execute" => ("process.execute", Some(Run)),
        "process.shell" => ("process.shell", Some(Run)),
        "process.inspect" => ("process.inspect", Some(Sys)),
        "system.inspect" => ("system.inspect", Some(Sys)),
        "log.write" => ("log.write", Some(Write)),
        "http.request" => ("http.request", Some(Net)),
        "network.connect" => ("network.connect", Some(Net)),
        "network.datagram" => ("network.datagram", Some(Net)),
        "network.bind" => ("network.bind", Some(Net)),
        "network.listen" => ("network.listen", Some(Net)),
        "cli.prompt" => ("cli.prompt", None),
        "cli.read" => ("cli.read", None),
        "sleep" => ("sleep", None),
        "web.session" => ("web.session", None),
        _ => return None,
    })
}
impl From<scr_permissions::Error> for NativeError {
    fn from(error: scr_permissions::Error) -> Self {
        use scr_permissions::Error;
        let kind = match error {
            Error::LimitExceeded => "ResourceLimitError",
            Error::Unavailable => "PermissionError",
            _ => "TypeError",
        };
        Self::new(kind, error.to_string())
    }
}

/// Owned host settings. Environment values are an isolated snapshot, never a
/// mutation of the process environment. Hosts can inject a filtered snapshot.
#[derive(Debug, Clone)]
pub struct ContextOptions {
    pub working_directory: PathBuf,
    pub script_path: Option<PathBuf>,
    pub cli_arguments: Vec<OsString>,
    pub environment: BTreeMap<OsString, OsString>,
    pub database_bindings: Vec<crate::DatabaseBinding>,
    pub permissions: PermissionConfig,
    /// Extra literal values removed from rendered runtime diagnostics.
    pub redacted_values: Vec<String>,
}
impl Default for ContextOptions {
    fn default() -> Self {
        Self {
            working_directory: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            script_path: None,
            cli_arguments: Vec::new(),
            environment: std::env::vars_os().collect(),
            database_bindings: Vec::new(),
            permissions: PermissionConfig::default(),
            redacted_values: Vec::new(),
        }
    }
}

/// A short-lived view of host services for one native invocation. Streams are
/// borrowed from the embedding runtime; source locations refer to the script call.
pub struct RuntimeContext<'a> {
    pub working_directory: &'a mut PathBuf,
    pub script_path: Option<&'a Path>,
    pub cli_arguments: &'a [OsString],
    pub environment: &'a mut BTreeMap<OsString, OsString>,
    pub input: &'a mut dyn BufRead,
    pub output: &'a mut dyn crate::ScriptOutput,
    pub error: &'a mut dyn Write,
    pub cancellation: Option<Arc<AtomicBool>>,
    /// Opaque runtime identity for request/resource ownership checks.
    pub runtime_identity: Option<Rc<()>>,
    pub permissions: &'a PermissionConfig,
    pub call_span: Span,
    pub max_value_bytes: Option<usize>,
}
#[inline]
fn check_cancelled(cancellation: Option<&AtomicBool>) -> NativeResult<()> {
    if cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        Err(NativeError::new("Interrupted", "execution interrupted"))
    } else {
        Ok(())
    }
}

pub(crate) fn format_integer(value: i64, cancellation: Option<&AtomicBool>) -> NativeResult {
    check_cancelled(cancellation)?;
    let value = Value::String(value.to_string());
    check_cancelled(cancellation)?;
    Ok(value)
}

/// Stack storage is sufficient for every signed 64-bit decimal representation.
pub(crate) struct IntegerText {
    bytes: [u8; 20],
    len: usize,
}
impl IntegerText {
    pub(crate) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).expect("integer formatting produces ASCII")
    }
}

pub(crate) fn format_integer_text(
    value: i64,
    cancellation: Option<&AtomicBool>,
) -> NativeResult<IntegerText> {
    check_cancelled(cancellation)?;
    let mut text = IntegerText {
        bytes: [0; 20],
        len: 0,
    };
    let mut cursor = std::io::Cursor::new(text.bytes.as_mut_slice());
    write!(&mut cursor, "{value}").expect("a decimal i64 fits in 20 bytes");
    text.len = cursor.position() as usize;
    check_cancelled(cancellation)?;
    Ok(text)
}

impl RuntimeContext<'_> {
    pub fn check_cancelled(&self) -> NativeResult<()> {
        check_cancelled(self.cancellation.as_deref())
    }
    pub fn env(&self, name: impl AsRef<OsStr>) -> NativeResult<Option<&OsStr>> {
        self.check_cancelled()?;
        let name = name.as_ref();
        if !self.permissions.allows_legacy("environment.read") {
            let text = name.to_str().ok_or_else(|| {
                NativeError::new("EncodingError", "environment name is not UTF-8")
            })?;
            self.permissions.require_resource(
                "environment.read",
                &scr_permissions::Resource::environment(text)?,
            )?;
        }
        #[cfg(windows)]
        if let Some(name) = name.to_str() {
            return Ok(self
                .environment
                .iter()
                .find(|(key, _)| {
                    key.to_str()
                        .is_some_and(|key| key.eq_ignore_ascii_case(name))
                })
                .map(|(_, value)| value.as_os_str()));
        }
        Ok(self.environment.get(name).map(OsString::as_os_str))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeType {
    Any,
    Null,
    Bool,
    Int,
    Float,
    String,
    Bytes,
    List,
    Map,
    Callable,
    Object(&'static str),
    OneOf(Vec<NativeType>),
}
impl NativeType {
    fn accepts(&self, value: &Value) -> bool {
        match (self, value) {
            (Self::Any, _) => true,
            (Self::Null, Value::Null)
            | (Self::Bool, Value::Bool(_))
            | (Self::Int, Value::Int(_))
            | (Self::Float, Value::Float(_))
            | (Self::Bytes, Value::Bytes(_))
            | (Self::String, Value::String(_))
            | (Self::List, Value::List(_))
            | (Self::Map, Value::Map(_))
            | (Self::Callable, Value::Callable(_)) => true,
            (Self::OneOf(types), _) => types.iter().any(|ty| ty.accepts(value)),
            (Self::Object(name), Value::NativeObject(object)) => object.type_name() == *name,
            _ => false,
        }
    }
}
impl fmt::Display for NativeType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("any"),
            Self::Null => f.write_str("null"),
            Self::Bool => f.write_str("bool"),
            Self::Int => f.write_str("int"),
            Self::Float => f.write_str("float"),
            Self::String => f.write_str("string"),
            Self::Bytes => f.write_str("bytes"),
            Self::List => f.write_str("list"),
            Self::Map => f.write_str("map"),
            Self::Callable => f.write_str("callable"),
            Self::Object(name) => f.write_str(name),
            Self::OneOf(types) => {
                for (index, ty) in types.iter().enumerate() {
                    if index > 0 {
                        f.write_str(" or ")?;
                    }
                    write!(f, "{ty}")?;
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct NativeSignature {
    pub parameters: Vec<NativeType>,
    pub returns: NativeType,
    pub variadic: Option<NativeType>,
    pub optional: Vec<NativeType>,
}
impl NativeSignature {
    pub fn new(parameters: Vec<NativeType>, returns: NativeType) -> Self {
        Self {
            parameters,
            returns,
            variadic: None,
            optional: Vec::new(),
        }
    }
    pub fn with_optional(mut self, types: Vec<NativeType>) -> Self {
        self.optional = types;
        self
    }
    pub fn with_variadic(mut self, ty: NativeType) -> Self {
        self.variadic = Some(ty);
        self
    }
    fn validate(&self, name: &str, values: &[Value]) -> NativeResult<()> {
        if values.len() < self.parameters.len()
            || (self.variadic.is_none()
                && values.len() > self.parameters.len() + self.optional.len())
        {
            let expected = if self.parameters.len() == 1 {
                "exactly one argument".into()
            } else {
                format!("{} arguments", self.parameters.len())
            };
            let expected = if !self.optional.is_empty() && self.variadic.is_none() {
                format!(
                    "{} to {} arguments",
                    self.parameters.len(),
                    self.parameters.len() + self.optional.len()
                )
            } else if self.variadic.is_some() {
                format!("at least {} arguments", self.parameters.len())
            } else {
                expected
            };
            return Err(NativeError::type_error(format!(
                "{name}() expects {expected}, got {}",
                values.len()
            )));
        }
        for (index, value) in values.iter().enumerate() {
            let ty = self
                .parameters
                .get(index)
                .or_else(|| {
                    index
                        .checked_sub(self.parameters.len())
                        .and_then(|index| self.optional.get(index))
                })
                .or(self.variadic.as_ref())
                .ok_or_else(|| NativeError::type_error("invalid native signature"))?;
            if !ty.accepts(value) {
                return Err(NativeError::type_error(format!(
                    "{name}() argument {} requires {ty}, got {}",
                    index + 1,
                    value.type_name()
                )));
            }
        }
        Ok(())
    }
}

type ReentrantCallback = dyn Fn(&mut InvocationContext<'_>, &[Value]) -> InvocationResult;
type Callback = dyn Fn(&mut RuntimeContext<'_>, &[Value]) -> NativeResult;
#[derive(Clone)]
pub struct NativeFunction {
    signature: NativeSignature,
    callback: Rc<Callback>,
    reentrant: Option<Rc<ReentrantCallback>>,
    int_to_float: bool,
    int_to_string: bool,
}
impl NativeFunction {
    pub fn new(
        signature: NativeSignature,
        callback: impl Fn(&mut RuntimeContext<'_>, &[Value]) -> NativeResult + 'static,
    ) -> Self {
        Self {
            signature,
            callback: Rc::new(callback),
            reentrant: None,
            int_to_float: false,
            int_to_string: false,
        }
    }
    /// The strict language float converter, including finite-value validation.
    /// Its private identity permits integer conversion in bounded numeric plans.
    pub fn float_conversion() -> Self {
        let mut function = Self::new(
            NativeSignature::new(vec![NativeType::Any], NativeType::Float),
            |_, args| {
                let invalid = || {
                    NativeError::type_error(
                        "invalid conversion to float; expected a finite numeric value",
                    )
                };
                let value = match &args[0] {
                    Value::Float(value) => *value,
                    Value::Int(value) => *value as f64,
                    Value::Bool(value) => {
                        if *value {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    Value::String(value) => value.parse::<f64>().map_err(|_| invalid())?,
                    _ => return Err(invalid()),
                };
                if !value.is_finite() {
                    return Err(invalid());
                }
                Ok(Value::Float(value))
            },
        );
        function.int_to_float = true;
        function
    }

    pub(crate) fn is_float_conversion(&self) -> bool {
        self.int_to_float
    }

    /// The strict scalar string converter used by the language standard library.
    /// Its private identity permits integer calls without constructing host services.
    pub fn string_conversion() -> Self {
        let mut function = Self::new(
            NativeSignature::new(vec![NativeType::Any], NativeType::String),
            |_, args| {
                Ok(Value::String(match &args[0] {
                    Value::Null => "null".into(),
                    Value::Bool(value) => value.to_string(),
                    Value::Int(value) => value.to_string(),
                    Value::Float(value) if value.is_finite() => value.to_string(),
                    Value::String(value) => value.clone(),
                    _ => {
                        return Err(NativeError::type_error(
                            "str() requires a scalar value with a finite numeric value",
                        ));
                    }
                }))
            },
        );
        function.int_to_string = true;
        function
    }

    pub(crate) fn is_string_conversion(&self) -> bool {
        self.int_to_string
    }

    pub(crate) fn integer_string_input(&self, values: &[Value]) -> Option<i64> {
        if !self.int_to_string {
            return None;
        }
        match values {
            [Value::Int(value)] => Some(*value),
            _ => None,
        }
    }

    /// A host callable that may invoke script callbacks without losing their
    /// exception identity, control flow, source, or shared execution budget.
    pub fn reentrant(
        signature: NativeSignature,
        callback: impl Fn(&mut InvocationContext<'_>, &[Value]) -> InvocationResult + 'static,
    ) -> Self {
        Self {
            signature,
            callback: Rc::new(|_, _| {
                Err(NativeError::new(
                    "NativeError",
                    "reentrant function requires a runtime",
                ))
            }),
            reentrant: Some(Rc::new(callback)),
            int_to_float: false,
            int_to_string: false,
        }
    }
    pub(crate) fn is_reentrant(&self) -> bool {
        self.reentrant.is_some()
    }
    pub(crate) fn invoke_reentrant(
        &self,
        name: &str,
        context: &mut InvocationContext<'_>,
        values: &[Value],
    ) -> InvocationResult {
        context.checkpoint()?;
        self.signature
            .validate(name, values)
            .map_err(|error| context.error(error))?;
        let result = self.reentrant.as_ref().expect("reentrant callback")(context, values);
        context.checkpoint()?;
        let value = result?;
        value
            .validate()
            .map_err(|message| context.error(NativeError::from(message)))?;
        if !self.signature.returns.accepts(&value) {
            return Err(context.error(NativeError::new(
                "NativeError",
                format!(
                    "{name}() returned {}, expected {}",
                    value.type_name(),
                    self.signature.returns
                ),
            )));
        }
        Ok(value)
    }
    pub fn signature(&self) -> &NativeSignature {
        &self.signature
    }
    pub(crate) fn invoke(
        &self,
        name: &str,
        context: &mut RuntimeContext<'_>,
        values: &[Value],
    ) -> NativeResult {
        context.check_cancelled()?;
        self.signature.validate(name, values)?;
        let result = (self.callback)(context, values);
        context.check_cancelled()?;
        let value = result?;
        value.validate().map_err(NativeError::from)?;
        if !self.signature.returns.accepts(&value) {
            return Err(NativeError::new(
                "NativeError",
                format!(
                    "{name}() returned {}, expected {}",
                    value.type_name(),
                    self.signature.returns
                ),
            ));
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_reject_wrong_arity_and_implicit_numeric_conversions() {
        let signature = NativeSignature::new(vec![NativeType::Int], NativeType::Null);
        for args in [
            vec![],
            vec![Value::Int(1), Value::Int(2)],
            vec![Value::Float(1.0)],
            vec![Value::Bool(true)],
            vec![Value::String("1".into())],
        ] {
            assert_eq!(
                signature.validate("test", &args).unwrap_err().kind,
                "TypeError"
            );
        }
        assert!(signature.validate("test", &[Value::Int(1)]).is_ok());
    }

    #[test]
    fn scalar_and_union_constraints_preserve_value_kinds() {
        for (ty, value) in [
            (NativeType::Null, Value::Null),
            (NativeType::Bool, Value::Bool(false)),
            (NativeType::Int, Value::Int(0)),
            (NativeType::Float, Value::Float(0.0)),
            (NativeType::String, Value::String(String::new())),
            (NativeType::List, Value::list(vec![])),
            (NativeType::Map, Value::map(vec![])),
        ] {
            assert!(ty.accepts(&value));
            assert!(NativeType::Any.accepts(&value));
            assert_eq!(
                NativeType::OneOf(vec![NativeType::List, NativeType::Map]).accepts(&value),
                matches!(value, Value::List(_) | Value::Map(_))
            );
        }
    }
}

#[cfg(test)]
mod variadic_tests {
    use super::*;
    #[test]
    fn variadic_signatures_enforce_required_and_rest_types() {
        let signature = NativeSignature::new(vec![NativeType::Int], NativeType::Null)
            .with_variadic(NativeType::String);
        assert!(signature.validate("test", &[Value::Int(1)]).is_ok());
        assert!(
            signature
                .validate(
                    "test",
                    &[
                        Value::Int(1),
                        Value::String("x".into()),
                        Value::String("y".into())
                    ]
                )
                .is_ok()
        );
        assert!(
            signature
                .validate("test", &[])
                .unwrap_err()
                .message
                .contains("at least 1")
        );
        assert!(
            signature
                .validate("test", &[Value::Int(1), Value::Bool(true)])
                .unwrap_err()
                .message
                .contains("argument 2")
        );
    }
}

#[cfg(test)]
mod optional_tests {
    use super::*;
    #[test]
    fn optional_arguments_validate_arity_and_types() {
        let signature = NativeSignature::new(vec![NativeType::String], NativeType::Null)
            .with_optional(vec![NativeType::List, NativeType::Map]);
        assert!(
            signature
                .validate("process", &[Value::String("exe".into())])
                .is_ok()
        );
        assert!(
            signature
                .validate(
                    "process",
                    &[Value::String("exe".into()), Value::list(vec![])]
                )
                .is_ok()
        );
        assert!(
            signature
                .validate(
                    "process",
                    &[
                        Value::String("exe".into()),
                        Value::list(vec![]),
                        Value::map(vec![])
                    ]
                )
                .is_ok()
        );
        for args in [
            vec![],
            vec![Value::String("exe".into()), Value::Int(1)],
            vec![
                Value::String("exe".into()),
                Value::list(vec![]),
                Value::map(vec![]),
                Value::Null,
            ],
        ] {
            assert_eq!(
                signature.validate("process", &args).unwrap_err().kind,
                "TypeError"
            );
        }
    }
}
