//! Trusted host connection input. No backend code or script-supplied alias binding.
use crate::{MapKey, NativeError, NativeResult, Value};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone)]
pub enum DatabaseOption {
    Bool(bool),
    Integer(i64),
    Text(String),
}
#[derive(Clone)]
pub struct DatabaseBinding {
    pub name: String,
    pub dsn: String,
    pub user: String,
    pub password: String,
    pub options: BTreeMap<String, DatabaseOption>,
}
impl std::fmt::Debug for DatabaseBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DatabaseBinding { credentials: [REDACTED] }")
    }
}
impl DatabaseBinding {
    pub fn options_value(&self) -> Value {
        Value::map(
            self.options
                .iter()
                .map(|(name, value)| {
                    (
                        MapKey::String(name.clone().into()),
                        match value {
                            DatabaseOption::Bool(v) => Value::Bool(*v),
                            DatabaseOption::Integer(v) => Value::Int(*v),
                            DatabaseOption::Text(v) => Value::String(v.clone()),
                        },
                    )
                })
                .collect(),
        )
    }
    pub fn validate_all(bindings: &[Self]) -> NativeResult<()> {
        let invalid = || {
            NativeError::type_error("invalid, duplicate or over-budget trusted database binding")
        };
        if bindings.len() > 1024 {
            return Err(invalid());
        }
        let mut bytes = 0usize;
        let mut names = BTreeSet::new();
        for b in bindings {
            crate::permissions::Resource::database(&b.name).map_err(|_| invalid())?;
            if !names.insert(&b.name)
                || b.options.len() > 64
                || !matches!(
                    b.dsn.split_once(':').map(|p| p.0),
                    Some("sqlite" | "mysql" | "pgsql")
                )
            {
                return Err(invalid());
            }
            for text in [&b.name, &b.dsn, &b.user, &b.password] {
                if text.len() > 16384 || text.contains('\0') {
                    return Err(invalid());
                }
                bytes = bytes.saturating_add(text.len());
            }
            for (key, value) in &b.options {
                if key.is_empty() || key.len() > 64 || key.contains('\0') {
                    return Err(invalid());
                }
                bytes = bytes.saturating_add(key.len() + 32);
                if let DatabaseOption::Text(text) = value {
                    if text.len() > 16384 || text.contains('\0') {
                        return Err(invalid());
                    }
                    bytes = bytes.saturating_add(text.len());
                }
            }
            if bytes > 1024 * 1024 {
                return Err(invalid());
            }
        }
        Ok(())
    }
}
impl crate::Runtime {
    pub fn database_bindings(&self) -> &[DatabaseBinding] {
        &self.options.context.database_bindings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn binding(name: String) -> DatabaseBinding {
        DatabaseBinding {
            name,
            dsn: "sqlite::memory:".into(),
            user: String::new(),
            password: String::new(),
            options: BTreeMap::new(),
        }
    }
    #[test]
    fn registry_limits_and_duplicate_names_reject_without_disclosing_secrets() {
        let mut bindings: Vec<_> = (0..1024).map(|n| binding(format!("db{n}"))).collect();
        DatabaseBinding::validate_all(&bindings).unwrap();
        bindings.push(binding("extra".into()));
        assert!(DatabaseBinding::validate_all(&bindings).is_err());
        assert!(
            DatabaseBinding::validate_all(&[binding("same".into()), binding("same".into())])
                .is_err()
        );
        let mut entry = binding("inventory".into());
        entry.password = "x".repeat(16384);
        DatabaseBinding::validate_all(&[entry.clone()]).unwrap();
        entry.password.push('x');
        let error = DatabaseBinding::validate_all(&[entry.clone()]).unwrap_err();
        assert!(!error.message.contains(&entry.password));
        assert!(!format!("{entry:?}").contains(&entry.password));
    }
}
