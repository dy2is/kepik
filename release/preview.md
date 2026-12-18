**Kepik for Windows 10/11 x64** · Preview

1. Download **KepikSetup.exe** under Assets. It includes the desktop app, daemon and command-line tools. No adjacent folder or additional download is required.
2. Close Kepik and finish any running tasks. Open the installer, check the destination and choose install, update or repair.
3. Start Kepik from the Start menu. Check the preview build in Settings.

The ZIP remains available for manual extraction. This preview has GitHub build provenance and SHA-256 checksums. The executables have **no Windows Authenticode publisher signature**. Windows may show a warning. Keep protection enabled and stop if a security alert appears. This preview is separate from signed Stable and Nightly updates.

To verify the installer with GitHub CLI, run `gh attestation verify KepikSetup.exe --repo dy2is/kepik --signer-workflow dy2is/kepik/.github/workflows/preview.yml`.
