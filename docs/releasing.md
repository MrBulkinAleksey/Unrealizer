# Releasing

Two GitHub Actions workflows live in `.github/workflows/`:

| Workflow | Runs on | Does |
|---|---|---|
| `ci.yml` | push to `main`, every PR, by hand | `cargo fmt --check`; build, test and clippy on Ubuntu and Windows |
| `release.yml` | tags `v*`, PRs touching `packaging/` or the workflow, by hand | release builds for Linux and Windows, packaged and attached to a draft release |

Clippy is report-only in CI for now because `main` still has lint warnings. Once they are
cleared, change the step to `cargo clippy --workspace --all-targets --locked -- -D warnings`.

## Cutting a release

1. Bump `version` under `[workspace.package]` in `Cargo.toml` and commit to `main`.
2. Tag and push: `git tag v0.3.0 && git push urpackage v0.3.0`.
3. `release.yml` builds and creates a **draft** release with:
   - `unrealizer-<ver>-windows-x86_64-setup.exe` (Inno Setup installer, `packaging/windows/unrealizer.iss`)
   - `unrealizer-<ver>-windows-x86_64.zip`
   - `unrealizer-<ver>-linux-x86_64.tar.gz` (binaries + `packaging/linux/install.sh` + desktop entry)
   - `SHA256SUMS.txt`
4. Check the draft on the Releases page, edit the notes, and publish.

Running `release.yml` by hand (Actions tab, "Run workflow"), or opening a PR that changes
`packaging/`, builds the same files as workflow artifacts without making a release. Download
them from the run's summary page to test the installer.

## Packaging notes

- Linux builds on `ubuntu-22.04` so the binaries run on distros with glibc 2.35 or newer.
- The Windows installer installs per user by default (no admin prompt) and offers an
  all-users install. Uninstalling removes the PATH entry it added.
- Every download carries `LICENSE`, `LEGAL.md`, and `packaging/BRING-YOUR-OWN-GAME-FILES.txt`: no game assets ship with the tool.
