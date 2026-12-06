use super::{MAX_ENTRIES, MAX_RESOURCE_BYTES, fail, validate_resource};
use scr_runtime::permissions::Permission;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, SeqAccess, Visitor},
};
use std::fmt;

#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum Value {
    Bool(bool),
    Resources(Vec<String>),
}
impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PermissionValue;
        impl<'de> Visitor<'de> for PermissionValue {
            type Value = Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a permission boolean or bounded resource list")
            }
            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
                Ok(Value::Bool(value))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
                let mut resources = Vec::new();
                while let Some(resource) = seq.next_element::<String>()? {
                    if resources.len() >= MAX_ENTRIES || resource.len() > MAX_RESOURCE_BYTES {
                        return Err(de::Error::custom("permission rule limit exceeded"));
                    }
                    resources.push(resource);
                }
                if resources.is_empty() {
                    return Err(de::Error::custom(
                        "permission resource list must not be empty",
                    ));
                }
                Ok(Value::Resources(resources))
            }
        }
        deserializer.deserialize_any(PermissionValue)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Categories {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub db: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ffi: Option<Value>,
}
impl Categories {
    pub fn entries(&self) -> [(Permission, &Option<Value>); 8] {
        use Permission::*;
        [
            (Read, &self.read),
            (Write, &self.write),
            (Net, &self.net),
            (Env, &self.env),
            (Run, &self.run),
            (Db, &self.db),
            (Sys, &self.sys),
            (Ffi, &self.ffi),
        ]
    }
    fn is_empty(&self) -> bool {
        self.entries().iter().all(|(_, value)| value.is_none())
    }
}
fn enabled() -> bool {
    true
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Spec {
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub connections: std::collections::BTreeMap<String, Connection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub db: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ffi: Option<Value>,
    #[serde(default, skip_serializing_if = "Categories::is_empty")]
    pub deny: Categories,
}
impl Default for Spec {
    fn default() -> Self {
        Self {
            enabled: true,
            connections: Default::default(),
            read: None,
            write: None,
            net: None,
            env: None,
            run: None,
            db: None,
            sys: None,
            ffi: None,
            deny: Categories::default(),
        }
    }
}
impl Spec {
    pub fn entries(&self) -> [(Permission, &Option<Value>); 8] {
        use Permission::*;
        [
            (Read, &self.read),
            (Write, &self.write),
            (Net, &self.net),
            (Env, &self.env),
            (Run, &self.run),
            (Db, &self.db),
            (Sys, &self.sys),
            (Ffi, &self.ffi),
        ]
    }
    pub fn has_rules(&self) -> bool {
        self.entries().iter().any(|(_, value)| value.is_some()) || !self.deny.is_empty()
    }
    /// Structural validation only: never probe files, executables, registry entries or DNS
    /// while parsing an untrusted package manifest on an arbitrary host platform.
    pub fn validate(&self) -> Result<(), String> {
        if self.connections.len() > super::MAX_ENTRIES {
            return Err(fail("connection registry count exceeded"));
        }
        let bindings: Vec<_> = self
            .connections
            .iter()
            .map(|(name, connection)| connection.binding(name))
            .collect();
        scr_runtime::DatabaseBinding::validate_all(&bindings)
            .map_err(|_| fail("invalid or over-budget trusted connection registry"))?;
        if !self.enabled && self.has_rules() {
            return Err(fail(
                "enabled=false conflicts with selective permission rules",
            ));
        }
        let mut count = 0usize;
        let mut bytes = 0usize;
        for (entries, denying) in [(self.entries(), false), (self.deny.entries(), true)] {
            for (permission, value) in entries {
                let Some(value) = value else {
                    continue;
                };
                match value {
                    Value::Bool(allow) => {
                        count += 1;
                        if permission == Permission::Ffi && !denying && *allow {
                            return Err(fail(
                                "ffi grants are unsupported; no foreign loader is installed",
                            ));
                        }
                    }
                    Value::Resources(resources) => {
                        if matches!(permission, Permission::Sys | Permission::Ffi) {
                            return Err(fail(
                                "sys and ffi permission entries accept booleans only",
                            ));
                        }
                        for resource in resources {
                            validate_resource(permission, resource)?;
                            count += 1;
                            bytes = bytes.saturating_add(resource.len());
                        }
                    }
                }
                if count > MAX_ENTRIES || bytes > super::MAX_DOCUMENT_BYTES {
                    return Err(fail("permission rule limit exceeded"));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Connection {
    pub dsn: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub options: std::collections::BTreeMap<String, ConnectionOption>,
}
impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Connection { [REDACTED] }")
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum ConnectionOption {
    Bool(bool),
    Integer(i64),
    Text(String),
}
impl Connection {
    pub fn binding(&self, name: &str) -> scr_runtime::DatabaseBinding {
        scr_runtime::DatabaseBinding {
            name: name.into(),
            dsn: self.dsn.clone(),
            user: self.user.clone(),
            password: self.password.clone(),
            options: self
                .options
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        match v {
                            ConnectionOption::Bool(v) => scr_runtime::DatabaseOption::Bool(*v),
                            ConnectionOption::Integer(v) => {
                                scr_runtime::DatabaseOption::Integer(*v)
                            }
                            ConnectionOption::Text(v) => {
                                scr_runtime::DatabaseOption::Text(v.clone())
                            }
                        },
                    )
                })
                .collect(),
        }
    }
}
