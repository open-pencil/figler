# Figler

Elixir toolkit for reading, querying, and inspecting Figma files.

## Development

```sh
mix deps.get
mix ci
```

GitHub CI uses the shared `elixir-vibe/actions/.github/workflows/elixir-rustler-ci.yml` workflow for Rustler setup and Cargo caching.

A checkout builds the NIF from source; a Hex install downloads it precompiled (`Figler.Native.Module`, RustlerPrecompiled). `FIGLER_BUILD=1` forces a source build anywhere.

## Release

1. Bump `@version` in `mix.exs`, the install snippets in `README.md` and `guides/`, and date the `CHANGELOG.md` section.
2. Commit as `chore: prepare X.Y.Z`, push, and wait for CI.
3. Tag and push the tag: `git tag -a vX.Y.Z -m "Figler X.Y.Z" && git push origin vX.Y.Z`. `.github/workflows/release.yml` builds every target and attaches the archives to the tag's release.
4. When every target has built, download their checksums: `FIGLER_BUILD=1 mix rustler_precompiled.download Figler.Native.Module --all`.
5. Commit and push `checksum-Elixir.Figler.Native.Module.exs` as `chore: record precompiled NIF checksums for X.Y.Z`; it follows the tag, untagged.
6. Publish with `mix hex.publish`, which needs the maintainer's two-factor code.
7. Set the GitHub release notes from the version's `CHANGELOG.md` section: `gh release edit vX.Y.Z --notes-file <section>`.

Never move or force-push a release tag: the workflow rebuilds on every tag push, and the new archives would no longer match published checksums. Fix a release with a new version.

## Scope

- Keep the Figma `.kiwi` schema and Figma-specific container helpers here.
- Keep generic Kiwi parser, wire codec, DSL, and codegen in `../kiwi_codec`.
- Prefer generated `Figler.Schema.*` modules when exact Figma schema structs are needed; runtime map helpers are for tooling.
- Preserve compatibility with `../open-pencil-app/packages/core/src/kiwi/fig/codec/schema/fig.kiwi`.

## Generated Code Policy

- Generate schema-shaped Rust with RustQ templates/splices when code depends on Kiwi field numbers, enum values, or generated schema structure.
- Prefer `defrust` helpers for repeated generated Rust behavior when it can be expressed as valid Elixir.
- Keep Rusty-Elixir functional: use recursion, pattern matching, and accumulator-style helper APIs for repeated/counting behavior instead of introducing imperative loop/break/continue generator snippets.
- Treat loop/break/continue as RustQ-internal IR or last-resort Rust implementation details, not the normal Figler generator style.
- Prefer templates under `native/src/templates/` plus `RustQ.Rust` fragments over ad-hoc multiline Rust string interpolation.
- Figma semantics come from OpenPencil's reader, the `open-pencil-fig` and `open-pencil-scene-graph` crates: instance expansion, overrides, component props, swaps, layout, styles, and variable bindings. `native/src/effective.rs` builds the graph from them and `native/src/kiwi_serde.rs` turns their records into `KiwiRecord`s, which `Figler.Scene.Graph` reads through its native resource. Take OpenPencil reader changes by updating the crates, not by porting them; `mix figler.openpencil` compares the graph with OpenPencil's TypeScript reader.
- Do not add one-off native parsers for `.fig`, ZIP, or Kiwi containers in Figler. Reusable parsing/container speedups belong upstream in `kiwi_codec` or another shared package.
- Keep large real `.fig` oracle fixtures outside git. Use `mix figler.oracles --dir /path/to/oracle-fixtures` or `FIGLER_EXTERNAL_ORACLE_DIR` for external oracle runs.
