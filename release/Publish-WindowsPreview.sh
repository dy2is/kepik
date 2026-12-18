#!/usr/bin/env bash
# The publish job has no compiler and never executes candidate binaries.
set -euo pipefail
trap 'echo "::error::Preview publication stopped at line $LINENO"' ERR
repo=dy2is/kepik
api="repos/$repo"
[[ $GITHUB_RUN_NUMBER =~ ^[1-9][0-9]*$ ]]
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["workspace"]["package"]["version"])')
tag="preview-$version.$((GITHUB_RUN_NUMBER + 4))"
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
# Documentation pushes have no preview job of their own. Never publish an
# older product tree or a commit that is no longer on main. The compare API
# truncates files at 300, so fail closed rather than trust a partial list.
require_current_product() {
    local head
    head=$(gh api "$api/commits/main" --jq .sha)
    if [[ $head != "$GITHUB_SHA" ]]; then
        gh api "$api/compare/$GITHUB_SHA...$head" | jq -e '
          .status=="ahead" and (.files|type=="array" and length<300) and
          all(.files[]; .status!="renamed" and
            (.filename|startswith("docs/") or test("^[^/]+[.]md$")))' >/dev/null
    fi
}
require_current_product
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
require_current_product
gh api "$api/git/refs" -f ref="refs/tags/$tag" -f sha="$GITHUB_SHA" --silent
gh api -X PATCH "$api/releases/$id" -F draft=false -F prerelease=true -f make_latest=false \
    | jq -e 'select(.draft==false and .prerelease==true) | .html_url'
