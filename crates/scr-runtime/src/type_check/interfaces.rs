//! Entry-file contracts only: no module loading or default evaluation.
use scr_ast::{
    ClassDeclaration, FunctionDeclaration, InterfaceDeclaration, Program, StatementKind,
    TypeAnnotation,
};
use scr_diagnostics::{Diagnostic, Span};
use std::collections::{HashMap, HashSet, hash_map::Entry};

enum Declaration<'a> {
    Class(&'a ClassDeclaration),
    Interface(&'a InterfaceDeclaration),
    Ambiguous,
}

fn diagnostic(message: String, span: Span) -> Diagnostic {
    Diagnostic::new(message, span).with_code("E0311").with_help(
        "implement the interface's declared signature; unresolved module contracts are checked at runtime",
    )
}

fn primitive(name: &str) -> bool {
    matches!(
        name,
        "null"
            | "void"
            | "bool"
            | "int"
            | "float"
            | "string"
            | "bytes"
            | "list"
            | "map"
            | "callable"
    )
}

fn same_type(
    actual: &Option<TypeAnnotation>,
    expected: &Option<TypeAnnotation>,
    declarations: &HashMap<&str, Declaration<'_>>,
) -> Option<bool> {
    let (Some(actual), Some(expected)) = (actual, expected) else {
        return Some(actual.is_none() && expected.is_none());
    };
    if actual.name == expected.name {
        return Some(true);
    }
    if primitive(&actual.name) || primitive(&expected.name) {
        return Some(false);
    }
    let known = |name: &str| {
        matches!(
            declarations.get(name),
            Some(Declaration::Class(_) | Declaration::Interface(_))
        )
    };
    // Different module aliases may name the same lexical type. Their spelling
    // cannot prove a mismatch without loading code, so leave them unresolved.
    (known(&actual.name) && known(&expected.name)).then_some(false)
}

pub(super) fn check(program: &Program) -> Vec<Diagnostic> {
    let mut declarations = HashMap::new();
    for statement in &program.statements {
        let (name, declaration) = match &statement.kind {
            StatementKind::Class(class) => (class.name.name.as_str(), Declaration::Class(class)),
            StatementKind::Interface(interface) => (
                interface.name.name.as_str(),
                Declaration::Interface(interface),
            ),
            _ => continue,
        };
        match declarations.entry(name) {
            Entry::Vacant(entry) => {
                entry.insert(declaration);
            }
            Entry::Occupied(mut entry) => {
                entry.insert(Declaration::Ambiguous);
            }
        }
    }
    let mut errors = Vec::new();
    for statement in &program.statements {
        let StatementKind::Class(class) = &statement.kind else {
            continue;
        };
        if !matches!(
            declarations.get(class.name.name.as_str()),
            Some(Declaration::Class(_))
        ) {
            continue;
        }
        let mut lineage = Vec::new();
        let mut current = class;
        let mut visited = HashSet::new();
        let complete = loop {
            if lineage.len() == 64 || !visited.insert(current.name.name.as_str()) {
                break false;
            }
            lineage.push(current);
            let Some(parent) = &current.parent else {
                break true;
            };
            match declarations.get(parent.name.as_str()) {
                Some(Declaration::Class(parent)) => current = parent,
                _ => break false,
            }
        };
        let mut methods = HashMap::new();
        for ancestor in &lineage {
            for method in &ancestor.methods {
                methods.entry(method.name.as_str()).or_insert(method);
            }
        }
        let mut contracts = HashSet::new();
        for owner in &lineage {
            let mut direct = HashSet::new();
            for annotation in &owner.interfaces {
                // A duplicate on the current declaration is definite even if
                // its target is imported. Ancestor diagnostics belong to it.
                if !direct.insert(annotation.name.as_str()) && std::ptr::eq(*owner, class) {
                    errors.push(diagnostic(
                        format!("duplicate implemented interface {}", annotation.name),
                        annotation.span,
                    ));
                }
                if !contracts.insert(annotation.name.as_str()) {
                    continue;
                }
                let interface = match declarations.get(annotation.name.as_str()) {
                    Some(Declaration::Interface(interface)) => interface,
                    Some(Declaration::Class(_)) if std::ptr::eq(*owner, class) => {
                        errors.push(diagnostic(format!("class {} cannot implement {}: expected an interface, found a class", class.name.name, annotation.name), annotation.span));
                        continue;
                    }
                    _ => continue,
                };
                for required in &interface.methods {
                    let actual: Option<&FunctionDeclaration> =
                        methods.get(required.name.as_str()).copied();
                    let Some(actual) = actual else {
                        if complete {
                            errors.push(diagnostic(
                                format!(
                                    "class {} must implement {}->{}",
                                    class.name.name, interface.name.name, required.name
                                ),
                                class.name.span,
                            ));
                            break;
                        }
                        continue;
                    };
                    if let Some(mismatch) =
                        crate::interface_contract::first_mismatch(actual, required, |a, e| {
                            same_type(a, e, &declarations)
                        })
                    {
                        errors.push(diagnostic(
                            format!(
                                "method {}->{} does not match interface {}: {}",
                                class.name.name, actual.name, interface.name.name, mismatch.detail
                            ),
                            mismatch.span,
                        ));
                        break;
                    }
                }
            }
        }
    }
    errors
}
