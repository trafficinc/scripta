//! Immutable host symbols shared by every lexical scope in one runtime.
use crate::{NativeError, NativeResult, Runtime, Value};

impl Runtime {
    /// Register an immutable, case-sensitive bare constant. Constants accept
    /// null, bool, int, finite float, string and bytes, and cannot share a name
    /// with a function. Registration validates the runtime's logical value limit.
    pub fn register_constant(&mut self, name: impl Into<String>, value: Value) -> NativeResult<()> {
        let name = name.into();
        if !crate::native::valid_identifier(&name) {
            return Err(NativeError::new(
                "RegistryError",
                format!("invalid constant name {name}"),
            ));
        }
        if self.constants.contains_key(&name) || self.environments.has_function_name(&name) {
            return Err(NativeError::new(
                "RegistryError",
                format!("constant or function {name} is already registered or declared"),
            ));
        }
        if !matches!(
            value,
            Value::Null
                | Value::Bool(_)
                | Value::Int(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Bytes(_)
        ) {
            return Err(NativeError::new(
                "RegistryError",
                "constants require null, bool, int, finite float, string or bytes",
            ));
        }
        value
            .measure(0, self.options.max_value_bytes)
            .map_err(|message| NativeError::new("RegistryError", message))?;
        self.constants.insert(name, value);
        Ok(())
    }

    /// Inspect a registered constant without evaluating script code.
    pub fn get_constant(&self, name: &str) -> Option<&Value> {
        self.constants.get(name)
    }
}
