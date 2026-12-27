---
name: devops-data
description: Shell, CI, containers, SQL migrations, dry-runs and rollbacks.
---

# DevOps & Data Playbook

## 1. Inspect Live Topology & Blast Radius First
- Check existing configs, environment/secret injection, container/systemd units, CI workflows, and live database schema/row state before modifying anything.
- Never hardcode credentials, tokens, or environment-specific secrets in scripts, Dockerfiles, or migrations.

## 2. Idempotency, Dry-Runs & Rollbacks
- Write shell scripts, infra configs, and SQL migrations to be idempotent and cleanly reversible; prepare an explicit rollback path for schema or state changes.
- Run dry-runs, `EXPLAIN`/plan checks, or verified snapshots/backups before destructive migrations, volume wipes, or production rollouts.
- Surface every command failure immediately (`set -euo pipefail`, `$LASTEXITCODE` checks); never mask failing steps in pipelines.

## 3. Keep Pipelines & Containers Lean
- Match the repo's existing tooling, base images, and CI conventions without introducing fragile workarounds or unrequested complexity.

## 4. Verify Live Health End-to-End
- After applying changes, validate syntax/lint, execute builds or migrations, and verify actual service health, logs, and target endpoints or queries succeed.
