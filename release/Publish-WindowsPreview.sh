#!/usr/bin/env bash
# The publish job has no compiler and never executes candidate binaries.
set -euo pipefail
trap 'echo "::error::Preview publication stopped at line $LINENO"' ERR
repo=dy2is/kepik
api="repos/$repo"
tag=$(<release/preview.txt)
[[ $GITHUB_REPOSITORY == "$repo" && $GITHUB_REF == refs/heads/main ]]
[[ $tag =~ ^preview-[0-9]+\.[0-9]+\.[0-9]+\.[1-9][0-9]*$ ]]
cd preview
files=(Kepik-windows-x64.zip KepikSetup.exe kepik.exe kepik-desktop.exe kepik-daemon.exe kepik-tui.exe SHA256SUMS)
for file in "${files[@]}"; do
    gh attestation verify "$file" --repo "$repo" --source-digest "$GITHUB_SHA" \
      --signer-workflow "$repo/.github/workflows/preview.yml" --deny-self-hosted-runners
done
tr -d '\r' < SHA256SUMS | sha256sum -c --strict
# Require independent CI for this exact push, even if the build was faster.
for i in {1..90}; do
    status=$(gh api "$api/actions/workflows/tests.yml/runs?head_sha=$GITHUB_SHA&event=push&branch=main" \
      --jq '.workflow_runs[0].conclusion // "pending"')
    case "$status" in
      success) break ;;
      pending) sleep 20 ;;
      *) echo "::error::Workspace checks ended with $status"; exit 1 ;;
    esac
done
[[ $status == success ]]
[[ $(gh api "$api/commits/main" --jq .sha) == "$GITHUB_SHA" ]]
if gh api "$api/git/ref/tags/$tag" >/dev/null 2>&1; then
    echo "::error::Preview tag already exists"; exit 1
fi
# A new tag is created only after the draft assets are verified.
gh release create "$tag" "${files[@]}" --draft --target "$GITHUB_SHA" --prerelease --latest=false \
    --title "Kepik for Windows · $tag" --notes-file ../release/preview.md
id=$(gh release view "$tag" --json databaseId --jq .databaseId)
draft=$(gh api "$api/releases/$id")
jq -e --arg tag "$tag" --arg commit "$GITHUB_SHA" \
  '.draft and .prerelease and .tag_name==$tag and .target_commitish==$commit and (.assets|length)==7' <<< "$draft"
for file in "${files[@]}"; do
    digest=$(sha256sum "$file" | cut -d' ' -f1)
    jq -e --arg f "$file" --arg d "sha256:$digest" \
      '[.assets[]|select(.name==$f and .state=="uploaded" and .digest==$d)]|length==1' <<< "$draft"
done
gh api "$api/git/refs" -f ref="refs/tags/$tag" -f sha="$GITHUB_SHA" --silent
gh api -X PATCH "$api/releases/$id" -F draft=false -F prerelease=true -f make_latest=false \
    | jq -e 'select(.draft==false and .prerelease==true) | .html_url'
