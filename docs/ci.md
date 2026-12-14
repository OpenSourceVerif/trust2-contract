# CI runtime

The Test workflow runs the same Rust and frontend checks in parallel on Linux
and ARM macOS. The target is less than five minutes for a pull request with warm
build and tool caches. A new compiler or verification dependency lock requires a
cold installation; that cost is paid once per platform and dependency key.

## Baseline

[Run 49280146143](https://github.com/OpenSourceVerif/trust2-contract/actions/runs/49280146143)
passed on commit `f7021da` before the optimization. Durations below come from the
Actions step timestamps, in seconds.

| Step | Linux | macOS |
| --- | ---: | ---: |
| OCaml setup | 76 | 65 |
| Why3find installation (parallel with Rust setup) | 131 | 306 |
| Workspace tests | 273 | 334 |
| Charon tests | 207 | 230 |
| Frontend checks | 14 | 12 |

The old jobs serialized these stages. The default OCaml action cache contained
only the compiler, so installing Why3find compiled its dependencies again on
every run. Cargo ran the end-to-end, pipeline, and PCG integration binaries in
sequence, and the frontend waited for all of them.

## Job layout

- `frontend` installs from the pnpm lockfile and runs typechecking, all frontend
  regressions, and the production build once on Linux.
- `workspace` runs `cargo test --locked --workspace --exclude pipeline-viz
  --all-features` on both platforms, including verification and PCG tests.
- `pipeline` runs all pipeline-viz tests on both platforms. It builds the
  workspace Charon driver explicitly and passes its executable to the runner,
  avoiding nested driver builds in each test. The runner's temporary package
  targets and fresh extraction fingerprints remain isolated.
- `charon ui` runs all Charon UI cases on both platforms. `charon integration`
  runs the remaining integration targets, library/binary unit tests, and
  doctests. Integration targets are enumerated from Cargo metadata, so new
  targets are included automatically. Neither job installs OCaml or Why3find,
  which these tests do not need.
- The two existing `test (...)` check names remain as gates. They succeed only
  after every required suite succeeds, including the other platform. A failed,
  skipped, or cancelled dependency cannot produce a successful gate.

An updated PR cancels its superseded Test run. Job timeouts bound abandoned
work; they do not skip any tests.

## Caches

`.github/actions/setup-verifier` caches both the opam root and installed local
switch. The exact key includes OS, architecture, runner image family, the opam
manifest and lockfile, and the setup action. There is no fallback to a different
verification dependency lock. Every restore still runs
`opam install . --deps-only --locked` to validate the installation. Cache writes
happen immediately after installation, before tests.

`trust2-contract.opam.locked` pins the transitive dependency graph and the existing
Why3find git revision. To refresh it, install the desired dependencies in an
OCaml 5.4.1 switch, run `opam lock ./trust2-contract.opam`, and commit the lockfile.
Changing the compiler requires updating both the lock and setup action.

Rust caches have separate keys per suite and platform, and include complete
workspace builds, compiler binaries, and test executables. The generic
`rust-cache` action prunes binary/test targets even when workspace crate caching
is enabled, so these caches use `actions/cache` directly. Rust toolchain and
build-cache restoration run in parallel with verification-tool setup. The core
workspace cache also covers Charon's separate Cargo workspace,
used by the PCG integration tests. Cargo retains responsibility for invalidating
changed sources and dependencies; no test results are cached. CI enables the
pinned nightly's `checksum-freshness` mode so an unchanged source file with a new
checkout timestamp does not invalidate its cached build. Changed contents still
invalidate the build, even when their timestamp and size are unchanged. The
cache key includes the toolchains, manifests, lockfiles, workflow, setup action,
platform/image, suite, and commit. Its restore prefix reuses the latest compatible
build when a new source commit arrives, then saves that commit's updated build.
An additional platform/suite fallback retains reusable dependencies after
manifest or CI changes; Cargo validates compiler, build-option, and source
fingerprints before using any restored output.
This separates checksum builds from older mtime-based fingerprints. Debug information
and incremental compilation are disabled only in CI. Local build profiles and
normal `target/` directories are unchanged.

## Measuring changes

Use the Test workflow's job timestamps to compare the critical path, including
setup and cache restore/save. Record cold and warm runs separately. Re-running a
successful workflow checks the warm-cache path; the first run after a lock or
compiler change checks cold bootstrap. Do not report the longest test step alone
as the workflow duration.
