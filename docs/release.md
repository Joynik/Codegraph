# Release automation

The [release workflow](../.github/workflows/release.yml) runs on a pushed numeric tag such as
`0.1.0`. It verifies the tag against Cargo metadata. The runner builds and tests for Apple Silicon
on macOS. The archive contains the ad hoc signed executable, the `cg` symlink, README and Apache
license. GitHub Releases receives the archive and a SHA-256 file.

```text
version tag → checks → macOS arm64 archive → GitHub Release → Homebrew formula
```

Configure the repository Actions secret `HOMEBREW_TAP_SSH_KEY` before the first release. Use a
dedicated private SSH key whose public key has write access to `Joynik/homebrew-tap`. Never add key
material to source control. Only the tap checkout uses this credential.

The [Homebrew workflow](../.github/workflows/homebrew.yml) reads the published archive digest and
updates `Formula/codegraph.rb` on the tap's main branch. It skips superseded tags and unchanged
formulas. If this step fails after publication, run **Update Codegraph Homebrew formula** from
Actions with the existing release version. Do not recreate the tag or release.
