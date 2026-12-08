//! Source checking and execution interfaces.
use std::io::Write;

use scr_diagnostics::Diagnostic;

/// Validate syntax, declarations and statically known types without executing the program.
pub fn check(source: &str) -> Result<(), Vec<Diagnostic>> {
    check_with_extensions(source, &[])
}

pub(crate) fn check_with_extensions(
    source: &str,
    configured: &[scr_extension_host::ResolvedExtension],
) -> Result<(), Vec<Diagnostic>> {
    check_with_extensions_mode(source, configured, false)
}

pub(crate) fn check_with_extensions_mode(
    source: &str,
    configured: &[scr_extension_host::ResolvedExtension],
    experimental_fibers: bool,
) -> Result<(), Vec<Diagnostic>> {
    let tokens = scr_lexer::lex(source).map_err(|error| vec![error.into()])?;
    let program = scr_parser::parse_with_diagnostics(&tokens)?;
    let mut errors = crate::validation::validate(&program);
    if errors.is_empty() {
        let mut runtime = scr_runtime::Runtime::new();
        scr_stdlib::register(&mut runtime)
            .map_err(|error| vec![Diagnostic::new(error.to_string(), Default::default())])?;
        crate::extensions::register(&mut runtime)
            .map_err(|error| vec![Diagnostic::new(error.to_string(), Default::default())])?;
        for extension in configured {
            extension
                .manifest
                .register_signatures(&mut runtime)
                .map_err(|error| vec![Diagnostic::new(error.to_string(), Default::default())])?;
        }
        if experimental_fibers {
            #[cfg(feature = "experimental-fibers")]
            scr_runtime::fibers::register_signatures(&mut runtime)
                .map_err(|error| vec![Diagnostic::new(error.to_string(), Default::default())])?;
            #[cfg(not(feature = "experimental-fibers"))]
            return Err(vec![Diagnostic::new(
                "experimental fibers are not enabled in this CLI build",
                Default::default(),
            )]);
        }
        errors.extend(runtime.check_program(&program));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Parse then execute synchronously in a fresh environment with the standard library.
pub fn run(source: &str, output: &mut impl Write) -> Result<u8, scr_runtime::RuntimeError> {
    run_with_options(source, output, scr_runtime::RuntimeOptions::default())
}

/// Execute with explicit host metadata, permissions, and cancellation settings.
pub fn run_with_options(
    source: &str,
    output: &mut impl Write,
    options: scr_runtime::RuntimeOptions,
) -> Result<u8, scr_runtime::RuntimeError> {
    run_with_native_settings(
        source,
        output,
        options,
        None,
        scr_stdlib::StdlibOptions::default(),
    )
}

/// Execute with an injected buffered input stream instead of process stdin.
pub fn run_with_input(
    source: &str,
    output: &mut impl Write,
    options: scr_runtime::RuntimeOptions,
    input: impl std::io::BufRead + 'static,
) -> Result<u8, scr_runtime::RuntimeError> {
    run_with_native_settings(
        source,
        output,
        options,
        Some(Box::new(input)),
        scr_stdlib::StdlibOptions::default(),
    )
}

/// Execute with immutable native host settings, without global discovery.
pub fn run_with_native_settings(
    source: &str,
    output: &mut impl Write,
    options: scr_runtime::RuntimeOptions,
    input: Option<Box<dyn std::io::BufRead>>,
    native: scr_stdlib::StdlibOptions,
) -> Result<u8, scr_runtime::RuntimeError> {
    run_with_extensions(source, output, options, input, native, Vec::new())
}

pub(crate) fn run_with_extensions(
    source: &str,
    output: &mut impl Write,
    options: scr_runtime::RuntimeOptions,
    input: Option<Box<dyn std::io::BufRead>>,
    native: scr_stdlib::StdlibOptions,
    configured: Vec<scr_extension_host::ResolvedExtension>,
) -> Result<u8, scr_runtime::RuntimeError> {
    run_with_extensions_mode(source, output, options, input, native, configured, false)
}

pub(crate) fn run_with_extensions_mode(
    source: &str,
    output: &mut impl Write,
    options: scr_runtime::RuntimeOptions,
    input: Option<Box<dyn std::io::BufRead>>,
    native: scr_stdlib::StdlibOptions,
    configured: Vec<scr_extension_host::ResolvedExtension>,
    experimental_fibers: bool,
) -> Result<u8, scr_runtime::RuntimeError> {
    #[cfg(not(feature = "experimental-fibers"))]
    if experimental_fibers {
        return Err(Diagnostic::new(
            "experimental fibers are not enabled in this CLI build",
            Default::default(),
        )
        .into());
    }
    let configured = std::sync::Arc::new(configured);
    let start = options
        .context
        .script_path
        .as_ref()
        .map(|path| options.context.working_directory.join(path))
        .and_then(|path| path.parent().map(std::path::Path::to_owned))
        .unwrap_or_else(|| options.context.working_directory.clone());
    crate::packages::preflight_configured(&start, &options.interrupt_flag, &configured)
        .map_err(|error| Diagnostic::new(error.to_string(), Default::default()))?;
    let cancellation = options.interrupt_flag.clone();
    let loaded = scr_extension_host::LoadedExtensions::load(&configured, &cancellation)
        .map_err(|error| Diagnostic::new(error.to_string(), Default::default()))?;
    let mut runtime = scr_runtime::Runtime::with_options(options);
    if let Some(input) = input {
        runtime.set_input_stream(input);
    }
    let resolve_cancellation = cancellation.clone();
    let resolve_configured = configured.clone();
    runtime.set_module_resolver(move |base, name| {
        crate::packages::resolve_configured(base, name, &resolve_cancellation, &resolve_configured)
    });
    scr_stdlib::register_with_options(&mut runtime, native)
        .map_err(|error| Diagnostic::new(error.to_string(), Default::default()))?;
    crate::extensions::register(&mut runtime)
        .map_err(|error| Diagnostic::new(error.to_string(), Default::default()))?;
    loaded
        .register(&mut runtime)
        .map_err(|error| Diagnostic::new(error.to_string(), Default::default()))?;
    runtime.add_module_policy(move |path| {
        crate::packages::preflight_configured(
            path.parent().unwrap_or(path),
            &cancellation,
            &configured,
        )
    });
    if experimental_fibers {
        #[cfg(feature = "experimental-fibers")]
        return runtime
            .execute_source_with_fibers(
                source,
                scr_runtime::fibers::FiberOptions::default(),
                output,
            )
            .map(|outcome| match outcome {
                scr_runtime::ExecutionOutcome::Completed => 0,
                scr_runtime::ExecutionOutcome::Exited(code) => code,
            });
        #[cfg(not(feature = "experimental-fibers"))]
        return Err(Diagnostic::new(
            "experimental fibers are not enabled in this CLI build",
            Default::default(),
        )
        .into());
    }
    runtime.execute_source(source, output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_does_not_execute() {
        assert!(check("<?scr echo $undefined;").is_ok());
        assert!(run("<?scr echo $undefined;", &mut Vec::new()).is_err());
    }

    #[test]
    fn check_validates_syntax_without_execution() {
        assert!(check("<?scr function foo($x: int) { if ($x === 1) return; }").is_ok());
        assert!(check("<?scr echo").is_err());
        assert!(check("<?scr $x == $y;").is_ok());
        assert!(check("<?scr $x != $y;").is_ok());
        assert!(check("<?scr $x == ;").is_err());
        assert!(check("<?scr /* unfinished").is_err());
    }

    #[test]
    fn syntax_failure_prevents_all_execution() {
        let mut output = Vec::new();
        assert!(run("<?scr echo \"first\"; echo", &mut output).is_err());
        assert!(output.is_empty());
    }
}
