# Release automation

The [release workflow](../.github/workflows/release.yml) runs on a pushed numeric tag such as
`0.1.0`. It compares the tag with the version of the root `codegraph` package in Cargo metadata.
Workspace packages have [independent versions](modules.md#development-and-versions). Native runners
test and build macOS arm64, Linux x86_64 and Linux arm64. Linux uses Ubuntu 24.04 with glibc. Each
archive includes `codegraph`, `cg`, both Native workers, README, LICENSE and LICENSE-ty. The publish
job checks all three SHA-256 files before uploading all six assets together.

```text
version tag → three parallel builds → checksum verification → GitHub Release → macOS formula
```

Configure the repository Actions secret `HOMEBREW_TAP_SSH_KEY` before the first release. Use a
dedicated private SSH key whose public key has write access to `Joynik/homebrew-tap`. Never add key
material to source control. Only the tap checkout uses this credential.

The [Homebrew workflow](../.github/workflows/homebrew.yml) reads the published archive digest and
updates `Formula/codegraph.rb` on the tap's main branch. It skips superseded tags and unchanged
formulas. If this step fails after publication, run **Update Codegraph Homebrew formula** from
Actions with the existing release version. Do not recreate the tag or release.

## What the release includes

The workflow checks formatting, runs Clippy across workspace targets and runs workspace tests with
the locked dependencies. It builds the default `codegraph` binary, checks its architecture and ad
hoc signature on macOS, verifies both executable names and initializes a sample index from the
archive.

The default build includes all seven language providers and their adapters. Users supply language
servers separately. The workflow builds both [Rust](../tools/rust-native/README.md) and
[Python](../tools/python-native/README.md) workers from pinned sources. It checks a call in each
language through the extracted CLI. Homebrew installs both workers under `libexec`. The legacy
[optional worker](../tools/ra-native/README.md) lives outside the workspace and uses a separate
lockfile. Build and test it separately before using `--rust-native`.

## Local publication check

To enable the optional Python 3 check in a clone with the default Git hooks directory, create
`benchmarks/projects/private-names.txt` locally. Enter one literal name per line. Matching ignores
case. Append exact repository paths separated by `|` to allow a name in specific files. Git ignores
this list. The hook stops if the list is missing.

From the repository root, run `ln -s ../../scripts/pre-push .git/hooks/pre-push` if no pre-push hook
exists. The check scans outgoing commit messages, filenames and snapshots for local paths and listed
names. It also blocks CSV, JSONL and log files, and unexpected files under `benchmarks/`. Review the
flagged commit before trying again. This local check does not inspect compressed archives.
