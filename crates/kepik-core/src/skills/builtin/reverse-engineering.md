---
name: reverse-engineering
description: Binary/APK/protocol analysis, diffing rebuilds and safe backups.
---

# Reverse Engineering Playbook

## 1. Back Up & Preserve Working State First
- Before any destructive or device-mutating action (`adb uninstall`, `pm clear`, flashing, overwriting system/app data), pull a verified backup of user data, original binaries/APKs, and keys, and confirm the restore path works.
- Never overwrite or discard the last known-good build without keeping a checksummed copy.

## 2. Trace Static & Wire Evidence Directly
- Inspect headers, manifests, entitlements/permissions, symbol tables, smali/disassembly, strings, and live protocol/IPC traces rather than guessing behavior.
- Record confirmed offsets, signatures, protocol framing, and ruled-out hypotheses in `update_plan` notes so you never repeat dead ends.

## 3. Diff Rebuilds Before Installing
- Before installing or deploying a patched APK, firmware, or binary, diff its manifest, permissions, native libraries, resources, and signing certificate/signature against the working original to catch unintended drops or mismatches.
- Verify architecture/ABI compatibility, alignment, and signature verification locally before touching target devices.

## 4. Diagnose Mismatches Instead of Retrying Blindly
- When a patch, build, install, or handshake fails, stop repeating the same command; isolate the exact rejection (signature mismatch, SELinux/sandbox policy, anti-tamper check, framing error) and pivot your approach.
