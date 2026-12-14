**Windows 10/11 x64 preview** · Native Rust desktop, CLI, TUI and daemon.

1. Download **Kepik-windows-x64.zip** under Assets. The setup executable by itself needs the other files.
2. Extract the entire ZIP into a new folder. Close any running Kepik instances.
3. Run **KepikSetup.exe** next to the extracted **app** folder. Review the destination, then install, update or repair.

Hover over a message to copy the original text. The pencil opens your prompt as an unsent draft in a new branch. The branch button continues from a completed answer. Both keep the original conversation and share the same project files. Update Desktop and the daemon together.

This preview has GitHub build provenance and SHA-256 checksums. The executables have **no Windows Authenticode publisher signature**. Windows may show a warning. Keep protection enabled and stop if a security alert appears. This manual preview is separate from signed Stable and Nightly updates.

To verify the archive with GitHub CLI, run `gh attestation verify Kepik-windows-x64.zip --repo dy2is/kepik --signer-workflow dy2is/kepik/.github/workflows/preview.yml`.
