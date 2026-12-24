# deadwood

Find unused files, dependencies and symbols in TypeScript/JavaScript, Go, Rust,
and Lua projects. Deadwood is a Rust CLI for humans and agents: JSON is the
default, with bounded output, evidence, severity and analysis-completeness flags.

## Install

With [Homebrew](https://brew.sh), on macOS or Linux:

```console
brew install matt-riley/tools/deadwood
```

Each [release](https://github.com/matt-riley/deadwood/releases) has a binary for
macOS and Linux (glibc), as `deadwood_<darwin|linux>_<amd64|arm64>.tar.gz`, and a
`checksums.txt`. For example, on Apple Silicon:

```console
curl -fsSLO https://github.com/matt-riley/deadwood/releases/download/v0.1.5/deadwood_darwin_arm64.tar.gz
curl -fsSLO https://github.com/matt-riley/deadwood/releases/download/v0.1.5/checksums.txt
shasum -a 256 --check --ignore-missing checksums.txt
tar -xzf deadwood_darwin_arm64.tar.gz
./deadwood --version
```

Or build from source with a current stable Rust toolchain and a C compiler:

```console
cargo install --locked --git https://github.com/matt-riley/deadwood --tag v0.1.5 deadwood-cli
```

## Use

```console
deadwood .
deadwood . --format text
deadwood . --production
deadwood . --strict --workspace 'packages/*'
deadwood . --include unused_export,unused_type --include-entry-exports
deadwood . --exclude duplicate_export --fail-on high
deadwood . --trace-file src/service.ts
deadwood . --trace-export handler
deadwood . --trace-dependency serde
deadwood . --cache --watch
deadwood . --format sarif
```

Tests are included by default; use `--exclude-tests` or
`include_tests = false` in configuration. `--include-tests` overrides that
configuration. Production mode excludes tests and development dependencies.
Strict mode also enables production mode and prevents dependencies leaking
between a workspace and its ancestors.

Entry exports are treated as a public boundary unless
`--include-entry-exports` is set. `--all` enables every issue type and checks
entry exports. Runtime cycles are opt-in through `--include cycle`, `--all`,
or a configured `cycle` rule; type-only imports are not runtime edges.

`--include` and `--exclude` select **issue types**, not file paths. Configure
file selection with `project`, `exclude` and workspace settings below.
Workspace selectors accept package names, directory globs and negation
(`--workspace '!packages/legacy'`); analysis still follows cross-workspace edges.

### Output and exit codes

Formats: `json`, `text`, `compact` (alias for `text`), `markdown`, `sarif`
and `github-actions`. JSON includes `v`, `complete`, `ok`, `summary`,
`findings`, `diagnostics`, `dropped`, and optional `traces`/`fixes`.
Confidence describes certainty; severity controls the configured verdict.
Findings about a manifest entry point at the line that declares it.

- **0:** no selected failure.
- **1:** findings cross the `--fail-on` threshold (`error` by default;
  alternatives: `warn`, `high`, `none`).
- **2:** invalid input/configuration or incomplete analysis. Missing roots,
  malformed source, unreadable files and unsupported dynamic references are
  not silently treated as clean.

`--fail-on none` does not turn incomplete analysis into a success. Ordinary
unresolved references remain findings; fixes reject them even when filtered out.
JSON defaults to `--max-tokens 4000` (estimated at four bytes per token).
Use `0` for unlimited output. Limits from 1 to 19 are rejected before fixes
run. When the full report cannot fit, the minimum response keeps `v`,
`complete`, `ok` and the withheld finding count (`dropped.not_shown`).
When it has to leave findings out, it keeps the most useful ones: errors before
warnings, then higher confidence, then fixable ones, then broken references
before unused files, dependencies and symbols.
`--trace` includes all available file/export/dependency reference traces;
the targeted flags above narrow them. Traces are static reference citations,
not runtime execution traces.

`--debug`, `--performance`, `--duration` and `--memory` write diagnostics
to stderr without contaminating JSON. Memory reporting uses `ps` where available.

### GitHub Actions

This workflow annotates the lines of a pull request that have findings, and
fails on any finding of `error` severity. GitHub shows only the first ten error
annotations of a step; the log has them all:

```yaml
name: Deadwood
on:
  pull_request:

permissions:
  contents: read

jobs:
  deadwood:
    runs-on: ubuntu-latest
    env:
      DEADWOOD_VERSION: v0.1.5
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - name: Install Deadwood
        working-directory: ${{ runner.temp }}
        run: |
          url="https://github.com/matt-riley/deadwood/releases/download/$DEADWOOD_VERSION"
          curl -fsSLO "$url/deadwood_linux_amd64.tar.gz"
          curl -fsSLO "$url/checksums.txt"
          sha256sum --check --ignore-missing checksums.txt
          tar -xzf deadwood_linux_amd64.tar.gz
      - name: Find unused code
        run: |
          "$RUNNER_TEMP/deadwood" . --format github-actions
```

To send findings to code scanning instead, replace the last step with these two
and add `security-events: write` to `permissions`. `--fail-on none` leaves the
verdict to code scanning; incomplete analysis still fails the job.

```yaml
      - name: Find unused code
        run: |
          "$RUNNER_TEMP/deadwood" . --format sarif --fail-on none > "$RUNNER_TEMP/deadwood.sarif"
      - uses: github/codeql-action/upload-sarif@536ab0cf61cdc964bbc218ac93b5274e7c297b2c # v4.39.7
        if: ${{ !cancelled() }}
        with:
          sarif_file: ${{ runner.temp }}/deadwood.sarif
```

### Finding fields for agents

- `id` identifies a finding by its kind, file and name, so it stays the same when
  lines move or other code changes. Renaming the file or symbol gives a new id.
  SARIF uses it as the `deadwoodId/v1` partial fingerprint.
- `fixable` says whether `--fix` can change the finding, worked out by planning
  the fix. `fix_requires` lists any extra flags that needs. Nothing is fixable
  while `--fix` would refuse to run, and warnings never are.
- `summary.by_kind` counts every selected finding, including withheld ones.
  `dropped.by_kind` counts the withheld ones, and is omitted when there are none
  or the budget is too small to hold it.

```json
{"id":"568c649174bae5e2","kind":"unused_file","name":"src/dead.ts","fixable":true,"fix_requires":["--allow-remove-files"]}
```

## Analysis support

| Language | Discovery and resolution |
|---|---|
| TypeScript/JavaScript | Astro, Vue and Svelte component scripts, ESM/CommonJS, destructured bindings, barrels, namespace imports, aliases, JSONC/inherited tsconfig paths, source-first build outputs, workspace packages and conditional/wildcard package imports/exports |
| Go | go.mod/go.work, local replace directives within the scanned tree, complete package siblings, initializers, build tags and OS/architecture filename suffixes |
| Rust | Cargo workspace members and custom targets, build dependencies, nested modules, path attributes, grouped/aliased uses, self/super/crate paths, public library boundaries, static cfg and default/selected features |
| Lua | require/dofile/loadfile, returned module tables, configurable package paths and rock-to-module providers, Neovim/LÖVE entry conventions |

All four languages report unused files/dependencies/symbols and unresolved or
unlisted references. TypeScript additionally reports unused exports/types,
class/enum/namespace members, duplicate exports, optional peers, script binaries,
and pnpm catalog entries/references. Dependency usage is package-owned and
restricted to reachable files, not every import found anywhere in the tree.

Literal `import.meta.glob`, worker URL and Rust include paths create source
edges. Nonliteral module or worker paths produce incomplete-analysis
diagnostics instead of unsafe deletion candidates. A dynamic import with a
literal path keeps the target's exports because consumers can access the
whole namespace. Named re-exports keep the source binding they require.
Imported non-source files (CSS, JSON, `?raw`/`?url` assets) resolve when they
exist, and packages loaded by an imported stylesheet count as used.

`.astro`, `.vue` and `.svelte` files need no compiler. Deadwood reads their
frontmatter, `<script>` blocks, `<script src>` and stylesheet imports, and counts
names used in the markup as uses. A component that nothing imports is reported as
an unused file, but names inside a component are never reported or edited.
Markdown and MDX pages count as uses of the components they import when Astro,
VitePress or an MDX package is a dependency. A configured compiler for an
extension replaces this. MDX elsewhere, Marko and CoffeeScript files stay
unresolved because they can hide imports.

`cloudflare:*`, `bun:*` and `virtual:*` modules are provided by the platform, as are
`astro:*`, SvelteKit's `$app`/`$env` and Nuxt's `#imports`/`#app` when that
framework is a dependency. `$lib`, and `~`/`@` in Nuxt and `@` in Vue, resolve to
source without a tsconfig alias. An `@types` package counts as used with the
package it describes, when tsconfig names it, or when its globals appear in source.
Standard system commands in scripts are not unlisted binaries.

Declarations in generated Go files, Go test harnesses, exported receiver methods, Rust trait implementations/tests and LÖVE callbacks are conservatively
preserved. So are Rust items exported by attributes such as `#[no_mangle]`,
`#[wasm_bindgen]`, `#[napi]` and `#[pyfunction]`.
A Rust library's public API, including items re-exported with `pub use`, is not
reported unless `include_entry_exports` is set.

Rust receiver types are not inferred, so a method counts as used when any
reachable file calls a method of that name. Paths such as `Store::open` match
only the named type, or any type when the name is an alias.
Other Rust items are followed through `super`, `crate`, globs and re-exports to the
file that defines them, then matched by name.
Paths into another workspace crate are followed to its library, including through
`[lib] name`, renamed dependencies and `pub extern crate` or `pub use` re-exports.

Built-in entry adapters cover Next, Remix/React Router, Astro, SvelteKit, Nuxt,
Storybook, common Vue routing and auto-import plugins, and common test/config
files. Wrangler configuration files supply their `main` entries, including those of
each environment. Source files named in a `*.config.*` file, and ambient `.d.ts`
files, count as used. Framework adapters activate from package dependencies;
`plugins = ["neovim", "love"]` enables Lua conventions explicitly. Adapters
are package-relative, and runtime framework entries remain active in production.

### Native build profiles

```console
deadwood . --features fast --no-default-features
deadwood . --all-features --target aarch64-apple-darwin
deadwood . --go-tags integration --target linux/amd64
```

Rust target triples and Go OS/architecture pairs select static source conditions.
Unknown Rust cfg predicates are kept rather than guessed away.

## Configuration

An optional `deadwood.toml` is loaded from the project root, or use `--config`.
Paths are root-relative; workspace paths/entry patterns are package-relative.
Globs support braces and negation in `entries`/`project`. Gitignore rules
are respected unless `--no-gitignore` is set.

```toml
entries = ["src/index.ts", "scripts/*.ts", "!scripts/obsolete.ts"]
project = ["src/**/*.{ts,tsx}", "scripts/*.ts"]
exclude = ["generated", "**/*.generated.ts"]
include_tests = false
ignore_dependencies = ["@types/**"]
ignore_binaries = ["local-tool"]
ignore_unresolved = ["virtual:*"]
ignore_members = ["Internal.*"]
ignore_exports_used_in_file = true
tags = ["-internal"]

[paths]
"@app/*" = ["src/*"]

[rules]
unused_export = "warn"
duplicate_export = "off"
cycle = "warn"

[ignore_issues]
"src/compat.ts" = ["unused_export"]

[workspaces."packages/*"]
entries = ["src/index.ts"]
project = ["src/**"]
ignore_dependencies = ["workspace-tool"]
include_entry_exports = true

[lua_modules]
socket = "luasocket"
```

Other settings include `strict`, `production`, `include`,
`include_entry_exports`, `ignore_workspaces`, `lua_paths`, `plugins`,
`features`, `all_features`, `no_default_features`, `go_tags`, `target`,
and `compilers`. Unknown keys, invalid patterns, issue types and severities fail
validation. In `[ignore_issues]`, map a file path or glob to issue names.
An empty list suppresses every issue for matching files.

Start a comment with `deadwood-ignore` (all issues) or
`deadwood-ignore: unused_export` (exact issue name). A directive applies to
its own line and the next line. String literals do not count as comments.
Tag filters use adjacent documentation tags, e.g. `/** @internal */`.

## Failing only on new findings

### Baseline

```console
deadwood . --write-baseline deadwood-baseline.json
deadwood . --baseline deadwood-baseline.json
```

`--write-baseline` records the current findings, one per line and sorted, and
exits 0 unless the analysis is incomplete. It replaces an existing baseline but
refuses to overwrite any other file. Commit the file, then pass it with
`--baseline`: recorded findings are left out of the list, the summary and the
exit status, and `baseline.suppressed` counts them.

```json
"baseline":{"suppressed":12,"stale":1,"stale_entries":[{"id":"568c649174bae5e2","kind":"unused_file","file":"src/dead.ts","name":"src/dead.ts"}]}
```

Stale entries no longer match a finding. They never fail a run; write the
baseline again to drop them. They are not worked out while analysis is
incomplete, or for issue types that are switched off. Use the same scan flags
(such as `--production`) when writing and reading a baseline. Entries match by
finding `id`, so renaming a file or symbol makes its finding new again.

### Changed code

```console
deadwood . --since origin/main
```

`--since` analyses the whole project, then reports:

- every finding in a file changed since the merge base of `HEAD` and the ref,
  however old the finding is. Uncommitted and untracked files count as changed.
- a finding in an unchanged file only if the merge base did not have it, for
  example an export whose last use you removed.

For the second group Deadwood checks the merge base out into a temporary
directory and scans it with today's `deadwood.toml`, so expect about twice the
scan time. Your working tree and index are not touched. Because both sides use
the same settings, a settings change alone adds no findings in unchanged files.
If the merge base cannot be analysed, only changed files are reported and a
`since_comparison` diagnostic says why.

```json
"since":{"ref":"origin/main","merge_base":"2d3218ac…","changed_files":3,"hidden":40}
```

`hidden` counts the findings left out. The ref must exist locally and share
history with `HEAD`; in GitHub Actions, check out with `fetch-depth: 0`.

### Combining them

Both filters can be used together and with `--workspace`; a finding must pass
all of them to be shown. Exit codes follow the findings that are left, and
incomplete analysis still exits 2. `--fix` only changes findings that are left,
and the counts above show how many it passed over. Files edited by `--fix` do
not count as changed in its rescan.

## Starting out and understanding findings

```console
deadwood init
deadwood explain unused_export
deadwood explain 568c649174bae5e2 --format text
```

`deadwood init [PATH]` writes a starter `deadwood.toml` in the project root. It
lists the entry points found without any settings, excludes fixture directories
that no other code imports, and turns on the Neovim or LÖVE conventions if they
apply. An existing file is only replaced with `--force`.

`deadwood explain <kind>` describes an issue type. `deadwood explain <id> [PATH]`
scans the project and explains one finding: what it means, the evidence and
references behind it, how to fix it (and whether `--fix` can), and how to
suppress or configure it. Give it the path and flags of the scan that reported
the finding; `--baseline` and `--since` do not hide anything from it. Both
commands print JSON unless given `--format text`.

`init` and `explain` are commands only as the first argument. On its own, either
word still scans a file or directory of that name if there is one, with a note on
stderr; `deadwood init .` always runs the command and `deadwood ./init` always
scans the directory.

## Compiler-backed Go

The default scan stays parser-only. `--semantic-go` opts into Go's compiler
bindings and a shared declaration/reference graph:

```console
deadwood . --semantic-go --go-downloads
deadwood . --semantic-go
deadwood . --semantic-go --go-tags integration --target linux/amd64 --production
```

Requires Go **1.26+**. The Rust binary embeds the small Go adapter and pinned
module files; no separate helper is needed. Normal semantic scans are offline.
`--go-downloads` permits missing module downloads; toolchain auto-downloads stay
disabled. Compilation/loading is bounded by `--go-timeout` (default 120 seconds,
range 1–3600).

This is trusted toolchain execution, including cgo—not a sandbox. Application
code, test functions and `go:generate` are not run. Compiler/dependency errors,
invalid adapter output and timeouts produce incomplete reports (exit 2), never
heuristic fallback, and block fixes.

The adapter honors modules/local replacements, root `go.work`, build tags,
OS/architecture, `CGO_ENABLED`, production/test profiles and embedded files.
Without a root `go.work`, every module that owns a scanned Go file is loaded on
its own terms (its `replace` lines, or a `go.work` between it and the root) and the
results are merged, so a symbol used from another module counts as used. Nothing
is written to the repository. If a module fails to load, the diagnostic names it
and the whole Go analysis is incomplete; `ignore_workspaces` leaves a module out.
Modules under `testdata`, `_*` and `.*` directories are skipped.
Compiler identities distinguish shadowing and same-named methods. Roots cover
initialization, main/test harnesses, configured entries and public library APIs.
`include_entry_exports = true` checks those APIs rather than assuming external
consumers. Interface dispatch and external value escapes are conservative;
references inside dead declarations no longer keep unreachable cycles alive.

Reports add bounded `analysis` metadata: effective compiler profile, completeness
and graph counts. Symbol traces follow declaration edges. Generated declarations
are not removal candidates. Results are recomputed every scan; only parsing and
Go's build caches are reused. Semantic Go file removal additionally requires
`--verify-command`. Go symbols are reported, not automatically deleted.

This backend covers package declarations and methods, not local/field cleanup
or flow-sensitive SSA/pointer analysis. Arbitrary reflection, plugins and foreign
entry points still need configured entries. Reachability applies to the selected
profile, not every deployment. Other languages' compiler backends are deferred.

### Explicit extension commands

`--preprocessor 'command args'` accepts a v1 JSON report on stdin and must
return a valid v1 report; it can be repeated. `--reporter 'command args'`
accepts that report and returns presentation text. Neither can override the
exit status determined from the original analysis.

Configured compilers map file extensions to commands that consume source on
stdin and emit TypeScript/JavaScript. They run only with `--allow-compilers`;
original source identities are retained and generated output is not auto-fixed.

```toml
[compilers]
widget = "my-widget-compiler --emit-typescript"
```

Commands use explicit argv parsing, not an implicit shell. Use a script for
pipelines. These are trusted local commands, not a sandbox.

## Guarded fixes

```console
deadwood . --fix --dry-run
deadwood . --fix
deadwood . --fix --allow-remove-files
deadwood . --fix --verify-command 'cargo test --all-features --target-dir target'
```

Fixes edit unused npm dependencies/catalog entries and remove unused TypeScript
export wrappers/specifiers while retaining declarations and their side effects.
Ambiguous transforms, generated sources and re-exports are skipped. Unreachable
file deletion requires `--allow-remove-files`. Only error-severity findings
selected by configuration/workspace filters are eligible.

Cargo/go.mod/rockspec dependency edits require an explicit `--verify-command`;
without one they are skipped. Choose verification covering the profiles you
intend to support. Default/anonymous expressions and native symbols are not
blindly deleted.

Incomplete analysis and unresolved references block fixes only in the packages
they could affect: the package with the problem, everything it contains, declares,
aliases or imports (transitively), and the manifests above it. A computed
reference could name any file, so it blocks file and export edits everywhere;
other packages' dependencies can still be removed if all of their code is already
in use and they do not call the package with the reference. Imports of existing
code that was not scanned are treated the same way. A missing file is assumed to
use only what its package can reach. Problems that cannot be limited to a package,
such as missing entries, unreadable files and failed compiler analysis, block
every fix. `skipped_fixes` lists each skipped package, its finding count and the
reasons; the exit code is still 2 when analysis is incomplete. If no safe fix
remains, the run is refused.

The planner rejects stale snapshots, symlinks and escaped paths. Apply creates byte-exact backups under
`.deadwood-backup/<run>/`, writes atomically, verifies when requested and
rescans. If a write or verification fails, rollback restores contents and permissions
for uncontested files. It leaves concurrent edits alone and reports conflicts
with the backup path. Arbitrary
side effects of your verification command are outside that transaction.
`--dry-run` skips cache writes as well as file edits.
Snapshots compare file contents, except for non-source files over 1 MiB, which are
compared by size and modification time.

The content-aware parse cache defaults to `.deadwood-cache`, or use
`--cache-location`. Discovery and the graph are rebuilt on every run.
Watch mode polls content changes, including external `--config` files,
manifests and created/deleted files. Unreadable inputs make analysis
incomplete and block fixes.

## Parity boundaries

The pinned Knip differential fixture verifies the TypeScript categories it
covers. This is **not a claim of complete Knip ecosystem parity**:

- The full Knip plugin/configuration-extractor catalog is not ported. Built-in
  adapters discover conventional entries, not every framework configuration
  string. Use explicit entries/paths/ignores or trusted compilers for the rest.
- Vue, Svelte and Astro scripts are read, not compiled: names in markup are matched
  as text, so an unused import in a component is not detected. Other component
  formats require a compiler.
- Parser-only native usage is conservative static analysis. Opt-in Go semantics
  adds compiler binding/type checking, but not full flow/reflection analysis.
  Rust macro expansion and full Cargo feature/target unification remain out of
  scope. Class-member matching is not a TypeScript type checker.
- Runtime-generated module names require configuration; unknown dynamic
  references block destructive fixes.
- LSP, editor integrations and MCP are deliberately out of scope.

## Development

```bash
cargo test --locked
cargo build --release --locked
mise run coverage
crap src --coverage lcov.info --diff --fail-above
crap backends/go --coverage backends/go/coverage.out --diff --fail-above
target/release/deadwood . --semantic-go --fail-on high
.pi/verify/run.sh
.pi/verify-clean
.pi/verify/doctor.sh
```

`.pi/verify/SKILL.md` is the verification recipe: how to drive the real CLI
against a throwaway project, what to observe for each feature, and its
coverage limits.

`tests/fixtures/knip-ts` compares findings with pinned Knip `6.41.0`;
any mismatch fails the test. Node.js/npm are required for that comparison.
Regression fixtures exercise all supported languages, actual CLI reporters,
cache invalidation, watch mode, suppressions, fixes and rollback. Rust native
fix verification runs Cargo offline; Go compilation is also checked when Go
is installed. Semantic Go fixtures require Go; `mise run install` primes the\npinned adapter dependency cache before offline tests.

Deadwood uses Conventional Commits. Releases publish four platform binaries
through the shared matt-riley-ci Release Please and Homebrew workflows.
