//! Runtime construction without acquiring a discarded default host context.
use super::*;

impl Default for Runtime {
    fn default() -> Self {
        Self::with_options(RuntimeOptions::default())
    }
}

impl Runtime {
    /// Construct a runtime with the supplied options and host context.
    pub fn with_options(options: RuntimeOptions) -> Self {
        Self {
            execution_cleanups: Default::default(),
            #[cfg(test)]
            disable_method_plans: Default::default(),
            #[cfg(test)]
            method_plans_executed: Default::default(),
            #[cfg(test)]
            disable_method_local_plans: Default::default(),
            #[cfg(test)]
            method_local_plans_executed: Default::default(),
            #[cfg(test)]
            disable_method_branch_plans: Default::default(),
            #[cfg(test)]
            method_branch_plans_executed: Default::default(),
            #[cfg(test)]
            disable_empty_method_scopes: Default::default(),
            #[cfg(test)]
            method_parameter_scopes_reused: Default::default(),
            #[cfg(test)]
            empty_method_parameter_scopes_released: Default::default(),
            #[cfg(test)]
            disable_comprehension_plans: Default::default(),
            #[cfg(test)]
            disable_scalar_comprehension_inputs: Default::default(),
            #[cfg(test)]
            scalar_comprehension_inputs_executed: Default::default(),
            #[cfg(test)]
            comprehension_plans_executed: Default::default(),
            #[cfg(test)]
            disable_compact_calls: Default::default(),
            #[cfg(test)]
            compact_calls_executed: Default::default(),
            #[cfg(test)]
            compact_frame_calls_executed: Default::default(),
            #[cfg(test)]
            force_compact_frames: Default::default(),
            #[cfg(test)]
            disable_integer_string_calls: Default::default(),
            #[cfg(test)]
            disable_prefixed_integer_strings: Default::default(),
            #[cfg(test)]
            prefixed_integer_strings_executed: Default::default(),
            #[cfg(test)]
            integer_string_calls_executed: Default::default(),
            environments: Default::default(),
            constants: Default::default(),
            map_indexes: Default::default(),
            #[cfg(test)]
            disable_literal_reads: Default::default(),
            #[cfg(test)]
            literal_reads_executed: Default::default(),
            #[cfg(test)]
            disable_variable_key_reads: Default::default(),
            #[cfg(test)]
            variable_key_reads_executed: Default::default(),
            #[cfg(test)]
            disable_nested_literal_reads: Default::default(),
            #[cfg(test)]
            nested_literal_reads_executed: Default::default(),
            #[cfg(test)]
            disable_literal_writes: Default::default(),
            #[cfg(test)]
            literal_writes_executed: Default::default(),
            #[cfg(test)]
            disable_variable_key_writes: Default::default(),
            #[cfg(test)]
            disable_scalar_map_updates: Default::default(),
            #[cfg(test)]
            scalar_map_updates_executed: Default::default(),
            #[cfg(test)]
            variable_key_writes_executed: Default::default(),
            exception_classes: Default::default(),
            execution: Default::default(),
            #[cfg(test)]
            disable_argument_validation_reuse: Default::default(),
            #[cfg(test)]
            argument_validations_reused: Default::default(),
            #[cfg(test)]
            disable_call_reuse: Default::default(),
            #[cfg(test)]
            disable_captured_calls: Default::default(),
            #[cfg(test)]
            captured_calls_executed: Default::default(),
            #[cfg(test)]
            disable_shared_parameter_names: Default::default(),
            #[cfg(test)]
            force_field_snapshot: Default::default(),
            #[cfg(test)]
            force_hashed_fields: Default::default(),
            #[cfg(test)]
            disable_method_cache: Default::default(),
            #[cfg(test)]
            disable_field_reads: Default::default(),
            #[cfg(test)]
            disable_map_literal_index: Default::default(),
            #[cfg(test)]
            fail_map_literal_index_after: Default::default(),
            identity: Default::default(),
            options,
            #[cfg(test)]
            disable_integer_loops: Default::default(),
            #[cfg(test)]
            integer_loops_executed: Default::default(),
            #[cfg(test)]
            disable_integer_foreach: Default::default(),
            #[cfg(test)]
            integer_foreach_executed: Default::default(),
            #[cfg(test)]
            disable_dictionary_loops: Default::default(),
            #[cfg(test)]
            dictionary_loops_executed: Default::default(),
            #[cfg(test)]
            float_loops_executed: Default::default(),
            #[cfg(test)]
            disable_numeric_calls: Default::default(),
            #[cfg(test)]
            force_numeric_calls: Default::default(),
            #[cfg(test)]
            disable_integer_numeric_calls: Default::default(),
            #[cfg(test)]
            integer_numeric_calls_executed: Default::default(),
            #[cfg(test)]
            disable_numeric_annotations: Default::default(),
            #[cfg(test)]
            disable_primitive_annotations: Default::default(),
            #[cfg(test)]
            disable_numeric_parameter_scopes: Default::default(),
            #[cfg(test)]
            numeric_parameter_scopes_reused: Default::default(),
            #[cfg(test)]
            disable_numeric_setup_elision: Default::default(),
            #[cfg(test)]
            numeric_setup_elisions: Default::default(),
            #[cfg(test)]
            numeric_calls_executed: Default::default(),
            #[cfg(test)]
            numeric_predicates_executed: Default::default(),
            #[cfg(test)]
            disable_prepared_calls: Default::default(),
            #[cfg(test)]
            prepared_calls_executed: Default::default(),
            #[cfg(test)]
            interrupt_prepared_after_ticks: None,
            #[cfg(test)]
            disable_prepared_integer_proof: Default::default(),
            #[cfg(test)]
            prepared_integer_calls_executed: Default::default(),
            #[cfg(test)]
            disable_numeric_call_loops: Default::default(),
            #[cfg(test)]
            numeric_call_loops_executed: Default::default(),
            #[cfg(test)]
            disable_method_call_loops: Default::default(),
            #[cfg(test)]
            disable_structured_method_call_loops: Default::default(),
            #[cfg(test)]
            method_call_loops_executed: Default::default(),
            #[cfg(test)]
            disable_prepared_method_calls: Default::default(),
            #[cfg(test)]
            prepared_method_calls_executed: Default::default(),
            #[cfg(test)]
            disable_copy_validation: Default::default(),
            #[cfg(test)]
            copy_validations_executed: Default::default(),
            error_stream: Default::default(),
            input_stream: Default::default(),
            module_policy: Default::default(),
            module_resolver: Default::default(),
        }
    }

    // Storage for a shared world, never an independently executing host context.
    // Attach the caller's world (including context, limits, identity and streams)
    // before invocation. Preparing storage must not re-read cwd or environment.
    #[cfg(feature = "experimental-fibers")]
    pub(crate) fn fiber_storage() -> Self {
        Self::with_options(RuntimeOptions::with_context(ContextOptions {
            working_directory: std::path::PathBuf::new(),
            script_path: None,
            cli_arguments: Vec::new(),
            environment: Default::default(),
            permissions: PermissionConfig {
                allowed: Default::default(),
            },
            redacted_values: Vec::new(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supplied_options_keep_host_context_limits_and_fresh_identity() {
        let mut options = RuntimeOptions::default();
        options.context.working_directory = "fixture-owner".into();
        options.context.environment.clear();
        options
            .context
            .environment
            .insert("fixture".into(), "é".into());
        options.context.permissions.allowed.clear();
        options.max_source_bytes = 123;
        options.max_value_bytes = Some(1024);
        options.max_scopes = Some(7);
        options.max_output_bytes = Some(9);
        options.instruction_limit = Some(99);
        let runtime = Runtime::with_options(options);
        assert_eq!(
            runtime.options.context.working_directory,
            std::path::PathBuf::from("fixture-owner")
        );
        assert_eq!(runtime.options.context.environment.len(), 1);
        assert_eq!(
            runtime.options.context.environment[std::ffi::OsStr::new("fixture")],
            std::ffi::OsStr::new("é")
        );
        assert!(runtime.options.context.permissions.allowed.is_empty());
        assert_eq!(runtime.options.max_source_bytes, 123);
        assert_eq!(runtime.options.max_value_bytes, Some(1024));
        assert_eq!(runtime.options.max_scopes, Some(7));
        assert_eq!(runtime.options.max_output_bytes, Some(9));
        assert_eq!(runtime.options.instruction_limit, Some(99));
        assert!(!Rc::ptr_eq(&runtime.identity, &Runtime::new().identity));
        assert_eq!(runtime.environments.cursor.current, 0);
        assert!(runtime.execution.stack.is_empty());
    }

    #[cfg(feature = "experimental-fibers")]
    #[test]
    fn fiber_storage_starts_without_host_context_or_capabilities() {
        let runtime = Runtime::fiber_storage();
        assert!(
            runtime
                .options
                .context
                .working_directory
                .as_os_str()
                .is_empty()
        );
        assert!(runtime.options.context.environment.is_empty());
        assert!(runtime.options.context.cli_arguments.is_empty());
        assert!(runtime.options.context.permissions.allowed.is_empty());
        assert!(runtime.options.context.script_path.is_none());
        assert!(runtime.error_stream.is_none());
        assert!(runtime.input_stream.is_none());
        assert!(runtime.module_policy.is_none());
        assert!(runtime.module_resolver.is_none());
        assert!(!Rc::ptr_eq(
            &runtime.identity,
            &Runtime::fiber_storage().identity
        ));
    }
}
