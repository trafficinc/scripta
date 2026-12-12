# Packages

`scripta` includes a project-local package manager. Git sources need `git` on PATH;
local sources do not. Lookup uses a configured local/Git index; no public registry
or official catalog is bundled. Try the [local example](../examples/packages/main.scripta):
from `examples/packages`, run `scripta search`, `scripta add helpers --offline`,
`scripta install --locked --offline`, then `scripta main.scripta`.

## Use a package

From your project directory:

```sh
scripta init
# With a configured index:
scripta add scripta/template
# Or provide a source explicitly:
scripta add helpers --path ./lib/helpers
# Or install a Git package with semantic-version tags:
scripta add helpers --git https://example.com/team/helpers.git --version '^1.2'
# Or pin a branch, tag, or commit, resolved to an exact commit in the lockfile:
scripta add helpers --git https://example.com/team/helpers.git --rev v1.2.3
```

`init` creates a manifest and, when absent, a greeting source; it preserves existing
source and refuses to overwrite a manifest. `add` installs the graph and replaces
an existing dependency's source/constraint. Failed resolution preserves the old
manifest, lock and installation. Commands find the closest ancestor manifest;
`search` also works outside a project with an explicit/environment index.

CLI paths resolve from the current directory; saved paths resolve from their
manifest. `add` stores project-internal paths relatively and external/local Git
paths absolutely. Make external paths suitably relative before committing, then
reinstall for portability. Windows drive/UNC Git paths use forward slashes without
extended-length prefixes, including existing canonical-path manifests.

```scr
require "helpers" as Helpers;
echo Helpers::greeting();
```

Dependency names resolve to installed entry files, with existing local files taking
precedence. Only direct dependencies of the including file's closest manifest are
visible; functions resolve later loads relative to their definition file.

## Package lookup and search

Configure an index:

```toml
[registry]
index = "./scripta-index.toml"
# Or: index = "https://example.com/team/scripta-index.git"
```

Precedence is `--index`, `SCR_PACKAGE_INDEX`, then `[registry].index`. Manifest
paths resolve from the manifest; CLI/environment paths from cwd. Local files or
directories containing `scripta-index.toml` work directly. Git indexes are temporary
checkouts with a regular root index file, normal Git TLS/credentials, and no cache.

```toml
format = 1

[packages."scripta/template"]
description = "HTML templates"
source = { git = "https://example.com/team/template.git", version = "^1.0" }

[packages."scripta/db"]
description = "Local database helpers"
source = { path = "./libraries/db", version = "^1.0" }
```

Each entry has one `path` or `git` source. Local paths resolve from the index;
Git-hosted indexes require absolute Git URLs and forbid local sources. A Git entry
accepts `version` or `rev`, defaulting to `*` when neither is present. Format 1 is
limited to 4 MiB, 10,000 entries and 4,096 UTF-8 bytes per description. Unknown
fields, invalid names/options and malformed constraints fail validation.

```sh
scripta search                   # list catalog entries
scripta search template          # case-insensitive name/description substring
scripta search --index ./catalog/scripta-index.toml --offline
scripta add scripta/template
scripta add scripta/template --version '^2.0'
scripta add scripta/db --offline  # local index and local package source
```

`search` is a deterministic name/description substring lookup and never installs or
changes project files. `add` saves the resolved source/constraint, then pins content;
`--version`/`--rev` override the entry. `owner/name` is an identity, not an implied
GitHub URL, and must match `[package].name`. Explicit sources bypass lookup.

Offline lookup needs a local index. Offline `add` can reuse verified Git snapshots
but cannot fetch new ones. Install/update/execution use saved sources, so deleting
or editing the catalog has no effect until the next `add`.

## Package aliases and isolation

```scr
require "helpers" as Helpers;
require "other-tools" as Tools;
echo Helpers::greeting();
echo Tools::greeting();
```

Aliases are unquoted, case-sensitive lexical identifiers visible to nested functions
and retained callbacks. Modules have independent functions/variables; they cannot
access caller variables/functions. Registered natives remain available. All direct
module-scope functions, including unaliased local includes, are callable through
the alias; module variables are not exposed and no export declaration is needed.

Aliased `require` and `require_once` initialize once per canonical entry path per
runtime. Different aliases share that instance/state; distinct installed versions
have distinct paths. Cached instances live until runtime drop and count toward
scope limits. Editing source does not reload it. Every load rechecks resolution,
read permission, host policy and integrity; cycle detection precedes cache reuse.
A visible alias cannot change entry (`ModuleAliasError`), registered namespaces
cannot be aliases, and missing functions raise `ModuleError`. Static checking
validates syntax without loading modules.

Failed initialization publishes no alias/cache entry, preserves earlier bindings
and restores runtime loading state. Earlier output, file effects and successful
dependency initialization remain; retry is allowed. Aliases isolate names, not
capabilities or resource budgets.

Local files support the same alias syntax. Without `as`, includes retain shared
scope and duplicate-function rules. Unaliased `require_once` tracking is separate
for the application and each module; an initialized module entry is complete for
its own later unaliased loads. Prefer aliased `require` for libraries; it does not
provide fresh instances. Use repeated shared-scope loads only deliberately.

## Manifest

Applications need only `[dependencies]`; reusable libraries also need `[package]`:

```toml
[package]
name = "helpers"
version = "1.2.3"
entry = "src/main.scripta"

[dependencies]
strings = { git = "https://example.com/team/strings.git", version = "^1.0" }
config = { path = "../config", version = "^2.0" }
```

New manifests explicitly use `main.scripta`; omitted legacy entries resolve to
`main.scr`. Explicit `.scripta`, `.scta` and `.scr` entries work. Names are `name` or
`owner/name`, each part at most 64 characters, starting with a lowercase ASCII
letter and containing lowercase letters/digits, `_` or `-`. Quote `/` names in TOML.
Dependency and declared package names must match; unknown fields are rejected.

Git needs exactly one of `version` or `rev`. Constraints such as `^1.2`, `~1.2`,
`=1.2.3` and `>=1.0, <2.0` select the highest matching tag (`1.2.3` or `v1.2.3`),
whose declared package version must match. Revisions may be branches, tags or
commits and are locked to exact commits. Repositories need a root manifest;
subdirectory selectors, submodule fetching, install-time scripts and publishing
are not supported. Private sources use Git credentials with terminal prompts disabled.

Local sources may constrain versions and are copied, so source edits do not change
an installed package; use `update` to accept them. Relative local dependencies
inside a Git package must exist in its checkout.

## Native extension requirements

Requirements are independent of script dependencies:

```toml
[extensions]
mysql = { version = "^0.3", capabilities = ["prepare.native", "parameters.named", "transactions"] }
```

Expanded `[extensions.mysql]` spelling also works. `version` is required;
`capabilities` defaults empty. Case-sensitive names/capabilities come from
`version --verbose`. Constraints apply to the **connector API**, not the package,
Rust client or server version; prereleases need an explicit matching constraint.
Every capability is required; native downloads and optional requirements are unsupported.

SQLite is default; [MySQL](database-connectors.md#building-and-identifying-mysql-support)
and [cURL](curl.md) are opt-in builds. A same-named script library does not supply
a connector. Use a compatible executable, configured trusted library through
[scripta.ini v2](configuration.md#schema-version-2-installed-native-extensions),
or embedding registration. Requirements grant no permissions, credentials,
connectivity, server compatibility or SQL privileges.

| Operation | Validation |
| --- | --- |
| Add/install/update | Recover interrupted state first; check root requirements before staging and known root requirements before lookup. Check resolved direct/transitive manifests; do not fall back to older tags to satisfy native requirements. Requirement/resolution failure preserves previous project content. |
| Execution, test workers, server startup/config and each fresh request | Preflight the root and complete installed graph before initialization, even for unused declared dependencies. Cached/local module loads revalidate their project; startup failure is not catchable by root initializers. Watch requests use the original project and immutable source snapshot. |
| `check`, `test --list` | Source syntax/known types or discovery only; neither establishes native availability. |
| List/outdated/search/remove | Remain usable on an incompatible host; remove reuses verified retained snapshots. Graph access still honors installation/recovery locks. |

Lock format 1 stays host-independent; requirements live in checksummed manifests.
`--locked` freezes script sources/content, not the interpreter: a compatible root
native-requirement edit needs no new lock. Offline mode still enforces requirements,
and moving an installation to another binary/host triggers revalidation.

At most 64 extensions may each require 64 unique capabilities. Names use up to 64
lowercase ASCII letters/digits, `_` or `-`, starting with a letter; capabilities
are dotted ASCII identifiers up to 64 bytes. Constraints are at most 256 bytes.
Unknown fields, duplicates and wrong types are errors. Graph hashing adds filesystem
work; embedding cancellation is checked during traversal and hashing.

Custom hosts pass the actual `scr_cli::extensions::ExtensionInfo` catalog to
`scr_cli::packages::execute_with_extensions`, `check_execution_with_extensions`
and `resolve_with_extensions`; defaults use `compiled()`. Preflight root source,
then compose per-module checks with `Runtime::add_module_policy` **after** stdlib
registration. `filesystem.read` is checked before resolution/policy callbacks;
custom resolvers must enforce their own metadata-read policy. No requirement runs
a script or native build/install hook.

## Install and update

```sh
scripta install                   # reuse existing pins; resolve new/changed dependencies
scripta install --locked          # fail if the root manifest and lockfile differ
scripta install --locked --offline # use installed Git snapshots without network access
scripta update                    # resolve all dependencies again and accept source changes
scripta update --offline          # update local sources; Git resolution requires a network-capable install
```

Commit `scripta.toml`/`scripta.lock`; ignore `.scripta/` and `.scripta-install.lock`.
The format-1 lock records source, version, Git commit, SHA-256 checksum and the
private transitive graph. Versions can differ between packages; identical copies
are not deduplicated. Verified Git installations can be reused without fetching;
missing/changed snapshots need an online fetch of the locked commit or fail offline.
Local sources are checked against pins; accept edits with `update`. `--locked`
requires matching root and transitive entries.

### Interruption recovery

The persistent, versioned `.scripta-install.lock` uses OS leases; keep its inode
in place even while idle. Never delete it to bypass a live owner. Upgrade sharing
processes together. A legacy empty/unrecognized sentinel needs manual confirmation
that no old installer is running before removal.

Installs stage the graph in private `.scripta/install-transaction` with exact old/new
metadata. Recovery rolls back until commit-marker publication, then keeps the new
installation; a cleanup error can therefore accompany a completed commit. Finished
transactions move to `.scripta/install-cleanup` before deletion, retaining ownership
evidence until other contents are gone. Unknown nonempty directories are preserved.

Rerun install/add/update/remove to recover before manifest edits. Recovery itself
uses no sources/network/Git; the requested operation afterward has normal source
and offline requirements. Invalid journals, unexpected metadata and denied policies
retain state and fail closed. Descriptors are capped at 1 KiB, metadata copies at
16 MiB. Metadata must be writable, singly linked regular files; directory paths
must be real and control/journal files private on Unix.

Execution/resolution/list reject active installation or pending recovery without
repairing it. Shared leases cover validation reads, not an application's lifetime;
stop applications before updating dependencies. Root and `.scripta` must share a
filesystem. File synchronization does not make copied contents/directory entries
a power-loss transaction; this recovery covers process termination.

### Git supervision

CLI commands lazily start a helper owning private, identity-checked clone/index/hook
storage and a persistent executor group/job. On CLI disconnect, it signals the
group before reaping its child, then cleans storage; normal completion requires a
cleanup acknowledgement. Configured temporary-parent links are resolved before
allocation; replaced owned roots are preserved and reported. Local-only commands
start no helper. Git TLS, no-prompt, disabled-hook and LF policies stay in force.

On Unix, one registry generation covers the helper's lifetime, shared by all its
Git operations. A private per-user `.scripta-git-recovery-UID` directory persists
under the canonical temporary parent; its stable lock is not stale debris. This
requires private permissions, hard links and reliable advisory locks; unsupported
storage fails closed. The CLI
and executor hold independent leases before using storage. Startup scans only this
authenticated registry, recovering up to 16 abandoned idle or confirmed-cleanup
generations per startup; later commands continue any remaining backlog.
Writer exposure is recorded before forwarding Git requests. If the helper dies
during Git, unconfirmed storage is retained even after tracked processes exit;
their exit cannot prove every descendant stopped. Replaced roots/markers and
incomplete ownership records are preserved and reported for diagnosis. An interrupted
final marker removal can leave an ambiguous empty directory. Do not delete live
registry locks or edit records to force recovery. Windows keeps supervised cleanup;
durable recovery there is pending native identity/ACL integration.

Git arguments allow 256 entries/1 MiB raw bytes; versioned metadata frames allow
1 MiB encoded. Stdout/stderr each have a 4 MiB threshold checked during execution
and before result allocation. Captures can overshoot between checks: this is not
a disk quota. Credential-shaped/known URL diagnostics are redacted before a 16 KiB
display limit. Surviving valid registry evidence supports process-restart recovery;
this is not power-loss durability. Escaped groups and uninterruptible kernel work
remain outside the supervision contract. Library APIs remain direct; embedding
hosts own force-kill supervision.

### Execution and snapshot limits

Execution never fetches, runs Git or reads original sources. Stale/missing metadata
or checksum failures raise `PackageError`. Standard read permission, module policy
and include-depth limits still apply. Embedders opt in through
`Runtime::set_module_resolver` and composed policy; `scr_cli::pipeline` installs
startup/module preflight. `check` only examines supplied source.

Snapshots exclude `.git`, `.scripta` and `.scripta-install.lock`; other files,
including local untracked files, are included. Checksums ignore modes/timestamps.
Links, special files, non-UTF-8 names and backslashes in names are rejected.
Per-package limits are 64 MiB, 10,000 files and 64 directory levels; graphs allow
256 installations and 32 active package levels. These are installer limits,
not a sandbox for package code.

## Inspect and remove dependencies

```sh
scripta list                  # locked direct dependencies, versions, source kinds
scripta list --tree           # include private transitive dependencies
scripta outdated              # inspect direct dependency sources, without updates
scripta outdated --offline    # inspect local sources; report Git queries as skipped
scripta remove scripta/mysql  # remove a direct dependency and its private subtree
```

`list` reports the locked graph, not installed-file integrity. `outdated` reports
CURRENT, WANTED (highest saved-constraint match) and LATEST (highest stable tag),
including moving refs and local edits without version changes. Immutable commit
pins are intentional. Missing tags are reported; source failures error. Git queries
use `ls-remote`; offline checks are marked unknown. Completed reports succeed even
when updates exist. Both commands need a matching lock when dependencies exist
and leave project metadata/snapshots unchanged.

`remove` accepts direct dependencies, stages verified retained snapshots and prunes
that package's private subtree transactionally. Retained versions/checksums survive
moved/changed sources; copies still needed elsewhere stay installed. Missing or
corrupt retained snapshots fail without project changes; repair with install.
Removal needs neither network nor an index.

## Test a package

Run `scripta test` after installing dependencies; default sources are
`tests/*_test.scripta`. Optional `[test]` discovery/timeout/output settings are
preserved by package commands. No Python/testing package is needed;
see [testing](testing.md).
