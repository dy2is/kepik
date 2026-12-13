# Manual Windows release review

Before distributing a signed build, run the preflight on a dedicated, updated Windows host. It checks both final executables without launching them. Use the SHA-256 of the approved publisher's DER certificate from a separate trusted record.

```powershell
.\release\Test-WindowsVerification.ps1
.\release\Verify-Windows.ps1 -Directory $candidateDirectory -SignerCertificateSha256 $approvedCertificateSha256
```

The test uses temporary text fixtures. The preflight requires valid Authenticode signatures from the pinned publisher and active, up-to-date Microsoft Defender. It checks scan results, detection history and the final hashes. Treat errors, detections or missing output as a failed review. Historical detections involving the same file path require review as well.

Archive the JSON output with the source revision, target and compiler version. This is a manual check. It cannot prevent direct transfers and provides no guarantee of safety.

Keep any flagged file quarantined and suspend distribution pending investigation. Both desktop and terminal clients can start the daemon automatically. Publishers can request [Microsoft file analysis](https://www.microsoft.com/en-us/wdsi/filesubmission?persona=SoftwareDeveloper) of the exact build. Keep case details private.
