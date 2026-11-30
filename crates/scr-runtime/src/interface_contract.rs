//! Signature shape diagnostics shared by runtime and non-executing checks.
use scr_ast::{FunctionDeclaration, TypeAnnotation};
use scr_diagnostics::Span;

pub(crate) struct Mismatch {
    pub detail: String,
    pub span: Span,
}

fn annotation_name(annotation: &Option<TypeAnnotation>) -> &str {
    annotation
        .as_ref()
        .map_or("<unannotated>", |ty| ty.name.as_str())
}

pub(crate) fn first_mismatch(
    actual: &FunctionDeclaration,
    expected: &FunctionDeclaration,
    mut same_type: impl FnMut(&Option<TypeAnnotation>, &Option<TypeAnnotation>) -> Option<bool>,
) -> Option<Mismatch> {
    if actual.parameters.len() != expected.parameters.len() {
        return Some(Mismatch {
            detail: format!(
                "expected {} parameters, got {}",
                expected.parameters.len(),
                actual.parameters.len()
            ),
            span: actual.name_span,
        });
    }
    let type_detail = |label: &str,
                       actual: &Option<TypeAnnotation>,
                       expected: &Option<TypeAnnotation>| {
        let actual_name = annotation_name(actual);
        let expected_name = annotation_name(expected);
        if actual_name == expected_name {
            format!("{label} uses {actual_name}, but it resolves to a different type declaration")
        } else {
            format!("{label} requires {expected_name}, got {actual_name}")
        }
    };
    if same_type(&actual.return_type, &expected.return_type) == Some(false) {
        return Some(Mismatch {
            detail: type_detail(
                "return annotation",
                &actual.return_type,
                &expected.return_type,
            ),
            span: actual
                .return_type
                .as_ref()
                .map_or(actual.name_span, |ty| ty.span),
        });
    }
    for (index, (actual, expected)) in actual
        .parameters
        .iter()
        .zip(&expected.parameters)
        .enumerate()
    {
        let label = format!("parameter {} (${})", index + 1, actual.binding.name);
        let detail = if actual.variadic != expected.variadic {
            Some(format!(
                "{label} must be {}variadic",
                if expected.variadic { "" } else { "non-" }
            ))
        } else if actual.default.is_some() != expected.default.is_some() {
            Some(format!(
                "{label} must be {}",
                if expected.default.is_some() {
                    "optional"
                } else {
                    "required"
                }
            ))
        } else if same_type(&actual.annotation, &expected.annotation) == Some(false) {
            Some(type_detail(
                &label,
                &actual.annotation,
                &expected.annotation,
            ))
        } else {
            None
        };
        if let Some(detail) = detail {
            return Some(Mismatch {
                detail,
                span: actual.span,
            });
        }
    }
    None
}
