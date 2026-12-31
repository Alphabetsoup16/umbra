# Release review

[Overview](../README.md) · [Pilot protocol](alpha.md) · [Privacy](privacy.md)

Umbra targets Apple Silicon Macs with Git. Keep candidates local until the owner approves the exact artifacts. Developers building a package need Node 22.13+, Python 3.11+ with SQLite, stable Rust with rustfmt and Clippy, and Apple command line tools. Optional adapters and test runners have additional dependencies. Only importing legacy history requires the DuckDB CLI. No account, agent, managed runner or model is required for the navigation example.

## CLI compatibility

When upgrading, verify the documented commands, installation paths and existing single-symbol JSON fields. Additional JSON fields may appear. Use the command exit status and named fields instead of parsing terminal formatting. Experimental replay metrics and model weights can change as the evaluation improves. Run `umbra doctor --setup` after upgrading. Review any changes to the installed executable before renewing shared test approvals.

## Updating the CLI

Run `umbra update` to install a newer stable version or `umbra update --check` for a read-only check. Only those explicit requests contact release services for updates. Check `umbra --version` and `umbra doctor --setup` afterward. Review any hook changes separately. Existing shared test grants can become stale when the executable changes.

- Homebrew reads the tap formula from GitHub. Applying runs `brew update` followed by a targeted formula upgrade. Homebrew manages its own dependencies and trust prompts.
- The dedicated PyPI environment installs the exact wheel from PyPI with dependencies and index resolution disabled. Other virtual environments should use their own package manager.
- Standalone Apple Silicon builds use the same wheel. Umbra checks its SHA-256 against PyPI metadata, extracts only the CLI, checks signature integrity and version, then replaces the binary atomically. This trusts the PyPI publisher. An ad hoc signature does not establish developer identity.
- A failed check exits with an error. If staging is blocked, check for a running update before inspecting the adjacent `.umbra-update` directory. Preserve any previous binary before moving interrupted staging aside. For package manager errors, inspect the manager output and verify the installed version before retrying.

## Source review

- Review the release tree, author metadata, examples and issue forms for private data. Keep internal development history, model training artifacts and checkpoint refs out of the public repository.
- Check the [license](../LICENSE), [third-party notices](../THIRD_PARTY_NOTICES.md), model redistribution terms and [disclosure route](../SECURITY.md#report-privately).
- Exercise installation in a disposable home with missing clients, existing hooks and earlier versions. Verify upgrades, rollback and removal. Repeat on a separate account to catch dependencies on the developer's machine.

### Comparing separate histories

Build the CLI and every distribution from this repository alone. The exporter checks the committed file list, model weights and adapter digests. It rejects the retired `UMBRA_RELEASE_PEER` setting. Review a candidate here with its tests and attribution before changing any digest. Never overlay files from an experiment during packaging.

## Before inviting anyone

1. Select an immutable reviewed revision. Inspect the manifest, permissions, hidden files, author metadata and test payloads. Export only approved files from that revision into an empty directory. Inspect the archive independently, including any generated metadata. Never include the original Git database, shadow refs, private reports or host settings.
2. Test a separate macOS account without the development stack, with missing optional tools and with only one supported host. Confirm actual events land in that project's local store, then disconnect and verify unrelated settings. Test upgrades from the last supported build. Do not advertise untested clients.
3. The managed language runners and optional Hermes container integration search fixed Homebrew, local and system directories. Check that these are trusted by the account. Verify paths, versions, permissions and identities on each supported environment before broadening support. Never resolve privileged tools from a project directory.
4. Reproduce the coordination demo in a disposable project. Verify conflicting writers pause, simultaneous identical approved checks share execution and changed inputs invalidate approval. Compare the [offline walkthrough](demo.md) with the three-agent test. Keep its illustrative prediction separate from the verified coordination steps. Use synthetic data for any recording.
5. For each prospective tester, complete the [private contact check](../SECURITY.md#report-privately) before inviting them. Verify the owner acknowledged the reply and agree on a fallback. If the channel changes, repeat the check. Record only completion and date in the private invitation record. Never put messages or personal details in a release artifact.
6. Review [pilot reporting](alpha.md) and known limitations. Get owner approval for the exact build and audience. Wider release, additional clients and any visible prediction trial require their own decisions.

## Build the private candidate

Review the committed tree and use a new destination outside it.

```sh
python3 -IB scripts/release.py ../preview.zip
```

When paths change, review the complete file list and the path diff against the last approved tree. Only after approval, update `MANIFEST` in the exporter using the sorted public member paths, one per line, without the top-level archive directory on a clean tree or reviewed index. Content changes still require separate review.

The release boundary is the reviewed source ZIP. The exporter checks the SHA-256 of the adapter and weights, and rejects an unexpected source layout. An exported checkout must reproduce the identical ZIP. Build release binaries and Homebrew packages only from these extracted sources. A local developer binary or a generic Git archive is not a release artifact.

The exporter reads HEAD directly, skips working changes and rejects unexpected paths, links and binary data. It includes tests and documentation. Inspect the member list and compare the extracted bytes and executable bits with the approved tree. Verify the digest after transfer. Identify a build by its reviewed commit and checksum. A version string alone cannot distinguish private builds. The archive omits Git history and author metadata. File contents still need human review. Initialize a disposable Git repository around the extracted files for the [demo](demo.md) and first-run checks.

## Source distribution

Use the intended public repository name in place of `OWNER/REPO`. This runs the native build and package tests without distributing an executable. The formula builds from the exact source ZIP with Cargo.lock. It needs Rust at build time and installs no hooks.

```sh
python3 -IB scripts/pack.py ../source-candidate --source-only --repository OWNER/REPO
```

Verify the ZIP digest against the formula and the reviewed tree. Publish only the reviewed source asset under its matching version tag. GitHub's autogenerated archive has different bytes. Never overwrite a released asset. Verify that the URL serves the expected digest before merging the formula into the existing tap. Test installation, upgrade, rollback and removal in isolation. On Apple Silicon use the stable `/opt/homebrew/opt/umbra/bin/umbra` for setup. Disconnect before uninstalling. Do not mix manual and Homebrew installations.

## Optional binary distribution

From a clean, reviewed commit run the following command with a prospective owner and repository. The destination must be new and outside the checkout. Temporary storage must be outside Git.

```sh
python3 -IB scripts/pack.py ../candidate --repository OWNER/REPO
```

The builder exports the committed source, checks the release versions, fetches locked crates, compiles offline after fetching crates and runs the suites in disposable homes. Inspect the versioned source and arm64 archives, dependency checksums, license texts and `SHA256SUMS`. The generated `Formula/umbra.rb` targets a future GitHub release. No tap, tag or release is created. Test the formula against a private local copy before any publication. A tap install would use `brew install OWNER/TAP/umbra` once the tap and download exist.

Default builds use the linker's ad hoc signature for local validation only. For a separately authorized release, adding `--identity` with a Developer ID Application identity requests an Apple timestamp. Adding `--notary-profile` with a Keychain profile uploads the binary ZIP to Apple. Require an accepted response, verify Gatekeeper on a fresh Mac after downloading the exact artifact and verify the checksum through a separate trusted channel. A ZIP cannot carry a stapled ticket. Keep a tested previous build for rollback. Follow [Apple's notarization guidance](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow).

## Try the private package

Use a clean account. Compare the checksums with a trusted copy, run `shasum -a 256 -c SHA256SUMS` in the candidate directory, and extract the reviewed macOS ZIP into an empty directory. From that directory, on first install only, check that the destination is unused and owned by you.

```sh
./umbra --version
mkdir -p "$HOME/.local/lib/umbra"
install -m 700 ./umbra "$HOME/.local/lib/umbra/umbra-native"
~/.local/lib/umbra/umbra-native setup --check
```

Preview is read-only. For CLI use alone you can stop here and invoke the executable directly. After reviewing every destination and the privacy policy, use `~/.local/lib/umbra/umbra-native setup`. Check `~/.local/bin/umbra doctor --setup`. Use the absolute path if the launcher is outside PATH. Confirm delivery separately in each trusted client.

For manual upgrades, pause clients, preserve the last verified binary, install the replacement in a new file in the same directory, verify its hash and atomically rename it over the old binary. Preview setup again. For rollback first disconnect using the current installer, restore the previous binary and preview its setup. For removal preview `umbra setup --remove`, add `--apply` after review and remove the executable separately. Homebrew users must disconnect before uninstalling the formula. History and grants remain until separately removed.

## Public release decision

Keep public Git history separate from internal development. Review the source export against the intended public commit. Confirm redistribution terms, a private reporting route with a successful harmless test, and owner approval of the exact artifacts. Record a clean-account run, an actual upgrade and rollback, one real event per promoted client, and successful installation from the intended tap. Keep unsupported adapters experimental. Verify silent upgrades and automatic hints in a disposable managed checkout before publication.

### Repository settings for the clean export

GitHub settings stay with the original repository. Apply these controls again on the new repository before inviting users. Validate from an account without write access.

| Control | Expected result |
| --- | --- |
| Issues and templates | Issues enabled. A reader can select a bug, question or improvement form on the default branch. Verify that the security warning is visible. |
| Pull requests | Enable PRs and choose **Collaborators only**. Verify that the owner and invited collaborators can propose changes and an outside reader cannot. |
| Access | Review every collaborator, installed app, webhook and deploy key. Remove unneeded access before launch. Keep the wiki and unused automation disabled. |
| Main branch | When available, block force pushes and deletion. Restrict direct updates to maintainers. Test the intended maintainer workflow and recovery path before enforcing rules. |
| Security | Confirm Dependabot alerts, secret scanning and push protection where available. Test private vulnerability reporting from a second account before replacing the private alpha instructions. |
| Automation | Keep Actions disabled unless a workflow has been reviewed. Before enabling, pin external actions to reviewed commits and use read-only permissions by default. |

A contribution policy describes how to participate. GitHub enforces [pull request access](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/enabling-features-for-your-repository/disabling-pull-requests). Issue forms guide reports and cannot prevent someone from submitting sensitive material.

## Apple Silicon wheel

The **Publish umbra-cli** workflow runs manually against a reviewed version tag in the public repository. Keep the publish checkbox clear for a rehearsal. The job checks the release manifest, version and Rust suite, then installs the wheel offline in a disposable home. It exercises permission rejection, preview, connection, reinstall, disconnection and uninstall. Only the Linux publishing job can request an identity token. Restrict the GitHub environment `pypi` to reviewed release tags and require a reviewer before enabling publication. Match that environment, the repository and `publish-pypi.yml` in the PyPI trusted publisher.

To reproduce locally, use Python 3.11+ with the two pinned build dependencies in the workflow. Run `python -IB scripts/pypi.py ../wheel-candidate --offline` from a clean public checkout with the locked crates cached. The wheel ships the native executable, package metadata and licenses. No agent settings change on installation.

### Python installation

After the matching wheel is published, use a dedicated environment on Apple Silicon macOS 13+ with an arm64 Python. Do not mix this with another installation.

```sh
python3 -m venv "$HOME/.local/share/umbra-cli"
source "$HOME/.local/share/umbra-cli/bin/activate"
python -m pip install --only-binary=:all: umbra-cli
umbra --version
umbra setup --check
```

Review the preview before running `umbra setup`. The stable environment path keeps hooks working after deactivation. Other environments can run local commands but cannot connect hooks. Upgrade in the activated environment with `python -m pip install --upgrade --only-binary=:all: umbra-cli`. Check `umbra doctor --setup` afterward. Before uninstalling, preview `umbra setup --remove`, disconnect with `umbra setup --remove --apply`, then run `python -m pip uninstall umbra-cli`.
