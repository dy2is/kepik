# Windows x64 releases

## Automatic Windows previews

Every push to `main` runs the [workspace checks](../.github/workflows/tests.yml) inside the [preview workflow](../.github/workflows/preview.yml). Only a product change starts Windows packaging. Local edits and commits alone do not reach GitHub. Each successful publication creates a **Pre-release** with the exact source commit and leaves signed update channels unchanged. Documentation-only changes under `docs/` or in root Markdown files do not trigger builds.

The tag is `preview-X.Y.Z.N`. Cargo supplies the shared workspace version and N is the workflow run number plus the shared `PREVIEW_BUILD_OFFSET` in the preview workflow. The offset is six to reserve four manual builds and the locally distributed Previews 25 and 84. A rerun keeps its number and cannot overwrite a published tag. Checks-only runs and failed or superseded builds can leave gaps. The old `release/preview.txt` is historical only. For a local Windows rehearsal from the repository root, run `./release/New-WindowsPreview.ps1 -Directory C:\Temp\kepik-preview -BuildNumber 5` with a fresh directory. This exports `KEPIK_PREVIEW_BUILD` to Cargo for the application, setup and tests. It never publishes.

The Windows job tests setup, verifies the ZIP and scans all binaries with Defender. An isolated job signs provenance through GitHub. Publication requires independent workspace checks, verified attestations bound to this workflow and commit, and matching GitHub asset digests. If a check fails before publication, use **Re-run failed jobs** on the Windows preview run. GitHub reruns its dependent jobs, including publication and the update index. The build artifact is retained for seven days. After expiry, rebuild with **Re-run all jobs** if no draft or published tag exists. A failure during publication can leave an unpublished draft. Never promote it manually.

See [installation and verification](preview.md). Windows may warn about an unknown publisher. The GitHub signature verifies where the files came from. It does not confer Windows publisher trust.

## Signed releases

Only **Preview** builds exist so far. As of 2026-12-23 the repository has 13 `preview-X.Y.Z.N` prereleases from the [preview workflow](../.github/workflows/preview.yml) and no Stable release, so [Latest release](https://github.com/dy2is/kepik/releases/latest) returns 404 until the first signed Stable release is published. Preview builds are unsigned; they carry GitHub build provenance and SHA-256 checksums instead.

Signed **Stable** and **Nightly** builds come from the protected [Windows release](../.github/workflows/release.yml) workflow, which has not published a release yet. When it does, Stable is marked Latest and Nightly is marked **Pre-release** in [all releases](https://github.com/dy2is/kepik/releases). Stable and Nightly share the same signing and review process; Preview does not.

Download `Kepik-windows-x64.zip`, extract it, and run `KepikSetup.exe` beside the extracted `app/` directory. Setup checks the four bundled executables against the lengths and SHA-256 hashes recorded at build time. Keep them together.

GitHub Releases also offers `kepik.exe`, `kepik-tui.exe`, `kepik-daemon.exe`, `kepik-desktop.exe` and the signed updater `KepikSetup.exe` individually. Download all four application binaries to the same folder for portable use. `SHA256SUMS` covers the ZIP and the five separate executables. Compare `Get-FileHash -Algorithm SHA256 .\Kepik-windows-x64.zip` with the ZIP entry. Check the publisher before running anything.

## Configure publication once

[Windows release](../.github/workflows/release.yml) is opt-in. A new `v*` tag without the opt-in fails on a GitHub-hosted runner before requesting a signing machine. The signed workflow does not create or push tags.

1. Restrict creation of `v*` tags to release maintainers. Block updates and deletions. Enable immutable releases where available. Configure the [GitHub environment](https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments) `windows-release` with selected **tags** matching `v*`, required reviewers and self-review disabled. Confirm the plan supports these protections and the release job can request `contents: write`.
2. Provide an isolated, single-job Windows x64 runner with labels `self-hosted`, `Windows`, `X64`, `kepik-signing`. Restrict access outside the workflow to reviewed releases only. Labels alone provide no isolation. GitHub [recommends private repositories for self-hosted runners](https://docs.github.com/en/actions/how-tos/manage-runners/self-hosted-runners/manage-access). Never expose a signing host to pull requests, forks or arbitrary workflows. Leave publication disabled if this isolation is unavailable. Destroy the runner after each attempt.
3. Install a current Actions runner, Git, PowerShell 7.4+, Rustup with the [pinned toolchain](../rust-toolchain.toml) and `x86_64-pc-windows-msvc`, Visual Studio C++ Build Tools, and Windows SDK [SignTool](https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool) on PATH. Require active, updated Microsoft Defender, its PowerShell cmdlets, and permission to run [MpCmdRun](https://learn.microsoft.com/en-us/defender-endpoint/command-line-arguments-microsoft-defender-antivirus) elevated. Validate this on the isolated runner image.
4. Provision the signing identity in the runner account's `CurrentUser\My` certificate store with a hardware-backed signing provider usable by SignTool. Keep private keys off GitHub and out of the repository. Set these **environment variables** under GitHub Actions configuration variables for `windows-release`.

   | Variable | Value |
   | --- | --- |
   | `KEPIK_CERT_THUMBPRINT` | 40 hex digits for the Windows certificate selector. SignTool uses SHA-256 for the file and timestamp. |
   | `KEPIK_CERT_SHA256` | 64 hex digits from a separate trusted record of the approved publisher's DER certificate. |
   | `KEPIK_TIMESTAMP_URL` | Approved RFC 3161 timestamp service URL without credentials. |

5. Only after configuration, set the Actions **repository variable** `KEPIK_WINDOWS_RELEASE` to `enabled`. The hosted job needs this value before the protected environment becomes available.

## Release a reviewed revision

Update the workspace version and lockfile, run the acceptance gates in [CLAUDE.md](../CLAUDE.md), and review the exact revision including dependencies, build scripts and workflow. An authorized maintainer can then push one new tag matching `[workspace.package].version` in Cargo.toml with an initial `v`.

| Channel | Example Cargo version | Matching tag | GitHub publication |
| --- | --- | --- | --- |
| Stable | `0.7.0` | `v0.7.0` | Full release, marked Latest |
| Nightly | `0.7.0-nightly.20261214.1` | `v0.7.0-nightly.20261214.1` | Prerelease, never Latest |

Use `vX.Y.Z-nightly.YYYYMMDD.N` with a valid calendar date and a nonnegative run number without leading zeros. Increase the run number for another build on the same date. Each Nightly requires its own tagged prerelease version. There is no scheduled build or moving tag.

The hosted job checks the fixtures and inherited Cargo versions. Confirm the independent workspace checks for this revision and resolve any earlier Defender alert before approving the protected job. Approval permits signing **and** publication.

The runner passes the approved publisher fingerprint as `KEPIK_RELEASE_CERT_SHA256` to both Cargo builds so Desktop and Setup can validate updates against that pin. It builds with `--release --locked`, signs and verifies all four apps, then sets `KEPIK_SETUP_SOURCE` to the absolute directory holding their signed copies. It builds, signs and verifies setup, scans the ZIP and compares each ZIP member with the verified bytes. The JSON preflight reports in the job log include final hashes and Defender definition versions. Keep them with the source revision, target and compiler version.

Only verified downloads and their checksum file go to a new [draft release](https://docs.github.com/en/rest/releases/releases). The final step checks the tag again and requires the complete set of seven [GitHub asset digests](https://docs.github.com/en/rest/releases/assets) before publishing. GitHub uses separate requests for these operations. Avoid concurrent edits. On failure check the release state, investigate any incomplete draft and never publish it by hand. The workflow does not overwrite existing assets.

## Setup and desktop updates

Extract the complete Windows ZIP and run `KepikSetup.exe` beside its `app` folder. Setup looks for a remembered installation, then checks `%LOCALAPPDATA%\Programs\Kepik` and `%USERPROFILE%\.local\bin`. The package remains usable offline. Selecting a channel changes the GitHub lookup. The local install button always uses the bundled version. The GitHub action retrieves a newer setup or opens the release page for a development build. Setup refuses known downgrades.

Windows Desktop checks for updates at startup and every 30 minutes while focused. When minimized or unfocused, it keeps the deadline without scheduling update checks. Returning after the deadline triggers one check. Switching away and back before the deadline does not restart the interval. The default follows the installed build until a preference is saved. In Settings, choose **Kepik updates** to select Stable, Preview, Nightly or Off. Only release metadata is requested during checks, with no account, session or project data. The title bar shows a download icon for a newer version and a warning after failed automatic checks. A failed refresh preserves an existing offer. Select the icon to open update settings and start a download while working. Cancel from Settings, close normally to apply, or click the checkmark to request a normal close. Draft and active-turn checks still apply. Keep Desktop open until verification completes. Close other Kepik processes before replacing files.

The [index workflow](../.github/workflows/update-index.yml) reads all release pages on the runner after successful publication. It updates only the dedicated `kepik-updates` branch. Its `v1.json` lists the highest complete version of each channel, notes, file sizes and digests. An incomplete upload produces a warning and leaves other releases eligible. Run the workflow manually to bootstrap or repair the index. Reserve that branch for the workflow and restrict direct writes. No change to application version constants is required for a new build.

Clients read this static file from raw.githubusercontent.com. When the file is unavailable or at least one day old, Stable checks the GitHub Latest redirect directly. Preview and Nightly consult the GitHub Atom feed. Fallback downloads require the release SHA256SUMS and a bounded Content-Length for each file. Only the publisher uses the REST API. Automatic errors back off from 15 minutes to six hours or a longer server delay. Off disables automatic checks.

Windows preview builds without a pinned publisher verify the package hashes before handing off to Setup. The signed path requires the same publisher certificate for setup and the running installation. Certificate changes require a manually verified update. The first release and end-to-end testing against signed assets require the protected signing environment above.

## Local review

Run the offline checks from the workspace root on Windows. The first uses unsigned text fixtures and simulated policy failures. The second uses text fixtures and simulated builds, signing, preflight and GitHub requests for both channels.

```powershell
.\release\Test-WindowsVerification.ps1
.\release\Test-WindowsRelease.ps1
```

For manual preflight on a dedicated, updated Windows host, set `$candidateDirectory` to the directory containing the final files and `$approvedCertificateSha256` from the independent trusted record.

```powershell
.\release\Verify-Windows.ps1 -Directory $candidateDirectory -SignerCertificateSha256 $approvedCertificateSha256
```

The default checks the desktop and daemon. Add `-Scope Applications` to cover all four apps, `-Scope Installer` for `KepikSetup.exe`, or `-Scope Archive` for the ZIP scan only. Each executable requires valid Authenticode from the pinned publisher. Treat any error, missing output, file change or detection, including historical detections for the same path, as a failed review. These checks cannot guarantee safety or prevent direct transfers.

An earlier unsigned daemon triggered Defender. Both clients can start it automatically. Keep flagged files quarantined and suspend distribution pending investigation. Publishers can request [Microsoft file analysis](https://www.microsoft.com/en-us/wdsi/filesubmission?persona=SoftwareDeveloper) of the exact build. Keep case details private.
