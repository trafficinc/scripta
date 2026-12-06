use super::{MAX_DOCUMENT_BYTES, MAX_ENTRIES, MAX_RESOURCE_BYTES, fail, validate_resource};
use scr_runtime::permissions::Permission;
use std::{ffi::OsString, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlagRule {
    pub permission: Permission,
    pub deny: bool,
    pub resources: Option<Vec<String>>,
}
/// Interpreter prefix options. Paths following a source file never enter this parser.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub(crate) audit: Option<super::audit::Format>,
    pub(crate) audit_output: Option<PathBuf>,
    pub(crate) policy: Option<PathBuf>,
    pub(crate) unrestricted: bool,
    pub(crate) no_prompt: bool,
    pub(crate) rules: Vec<FlagRule>,
}
impl Options {
    pub(crate) fn active(&self) -> bool {
        self.policy.is_some() || self.unrestricted || !self.rules.is_empty()
    }
    pub(crate) fn prefix(args: &[OsString]) -> Result<(Self, usize), String> {
        let mut options = Self::default();
        let mut index = 0;
        let mut count = 0;
        let mut bytes = 0usize;
        while let Some(arg) = args.get(index) {
            let Some(arg) = arg.to_str() else {
                let text = arg.to_string_lossy();
                if text.starts_with("--allow-")
                    || text.starts_with("--deny-")
                    || text.starts_with("--policy")
                {
                    return Err(fail("permission flags and resource lists must be UTF-8"));
                }
                break;
            };
            if arg == "-A" || arg == "--allow-all" {
                if options.unrestricted {
                    return Err(fail("repeated allow-all option"));
                }
                options.unrestricted = true;
            } else if arg == "--audit-permissions" || arg.starts_with("--audit-permissions=") {
                if options.audit.is_some() {
                    return Err(fail("repeated audit-permissions option"));
                }
                options.audit = Some(
                    match arg.strip_prefix("--audit-permissions=").unwrap_or("text") {
                        "text" => super::audit::Format::Text,
                        "json" => super::audit::Format::Json,
                        _ => return Err(fail("audit-permissions requires text or json")),
                    },
                );
            } else if let Some(path) = arg.strip_prefix("--audit-permissions-output=") {
                if options.audit_output.is_some() || path.is_empty() || path == "-" {
                    return Err(fail("select one new audit diagnostic file, never stdout"));
                }
                options.audit_output = Some(PathBuf::from(path));
            } else if arg == "--no-prompt" {
                if options.no_prompt {
                    return Err(fail("repeated no-prompt option"));
                }
                options.no_prompt = true;
            } else if arg == "--policy" || arg.starts_with("--policy=") {
                if options.policy.is_some() {
                    return Err(fail("select exactly one policy file"));
                }
                let path = if let Some(path) = arg.strip_prefix("--policy=") {
                    PathBuf::from(path)
                } else {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| fail("policy requires a file path"))?;
                    if value.to_string_lossy().starts_with('-') {
                        return Err(fail(
                            "policy requires a file path; use --policy= for a dash-prefixed path",
                        ));
                    }
                    PathBuf::from(value)
                };
                if path.as_os_str().is_empty() {
                    return Err(fail("policy path must not be empty"));
                }
                options.policy = Some(path);
            } else if let Some((deny, flag)) = arg
                .strip_prefix("--allow-")
                .map(|s| (false, s))
                .or_else(|| arg.strip_prefix("--deny-").map(|s| (true, s)))
            {
                let (category, resources) = flag
                    .split_once('=')
                    .map_or((flag, None), |(c, r)| (c, Some(r)));
                let permission = category
                    .parse::<Permission>()
                    .map_err(|_| fail("unknown permission flag category"))?;
                if resources.is_some() && matches!(permission, Permission::Sys | Permission::Ffi) {
                    return Err(fail("sys and ffi flags do not accept resource lists"));
                }
                let resources = if let Some(value) = resources {
                    if value.len() > MAX_DOCUMENT_BYTES {
                        return Err(fail("permission resource list exceeds byte limit"));
                    }
                    let mut resources = Vec::new();
                    for resource in value.split(',') {
                        validate_resource(permission, resource)?;
                        if resource.len() > MAX_RESOURCE_BYTES {
                            return Err(fail("permission resource exceeds byte limit"));
                        }
                        count += 1;
                        bytes = bytes.saturating_add(resource.len());
                        if count > MAX_ENTRIES || bytes > MAX_DOCUMENT_BYTES {
                            return Err(fail("permission rule limit exceeded"));
                        }
                        resources.push(resource.to_owned());
                    }
                    Some(resources)
                } else {
                    count += 1;
                    if count > MAX_ENTRIES {
                        return Err(fail("permission rule limit exceeded"));
                    }
                    None
                };
                if permission == Permission::Ffi && !deny {
                    return Err(fail(
                        "ffi grants are unsupported; no foreign loader is installed",
                    ));
                }
                options.rules.push(FlagRule {
                    permission,
                    deny,
                    resources,
                });
            } else {
                if arg.starts_with("--audit-permissions")
                    || arg.starts_with("--policy")
                    || arg.starts_with("--no-prompt=")
                    || arg.starts_with("--allow-all=")
                {
                    return Err(fail("malformed permission option"));
                }
                break;
            }
            index += 1;
        }
        if options.audit_output.is_some() && options.audit.is_none() {
            return Err(fail("audit output requires --audit-permissions"));
        }
        if options.unrestricted && !options.rules.is_empty() {
            return Err(fail("allow-all conflicts with selective permission rules"));
        }
        Ok((options, index))
    }
}
