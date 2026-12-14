**Windows 10/11 x64 preview** · Native Rust desktop, CLI, TUI and daemon.

1. Download **Kepik-windows-x64.zip** under Assets. The setup executable by itself needs the other files.
2. Extract the entire ZIP into a new folder. Close any running Kepik instances.
3. Run **KepikSetup.exe** next to the extracted **app** folder. Review the destination, then install, update or repair.

The pencil moves a prompt back to the composer and archives that message and everything after it in the same conversation. Project files stay unchanged. Use the branch button on a reply to continue separately.

After restarting Kepik, continue a Responses conversation that used tools. When the original provider items are missing, Kepik includes completed exchanges as quoted history. It does not rerun past actions or automatically resend failed messages. Restart Desktop and the daemon after updating.

This preview has GitHub build provenance and SHA-256 checksums. The executables have **no Windows Authenticode publisher signature**. Windows may show a warning. Keep protection enabled and stop if a security alert appears. This manual preview is separate from signed Stable and Nightly updates.

To verify the archive with GitHub CLI, run `gh attestation verify Kepik-windows-x64.zip --repo dy2is/kepik --signer-workflow dy2is/kepik/.github/workflows/preview.yml`.
