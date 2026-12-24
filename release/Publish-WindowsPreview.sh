#!/usr/bin/env bash
# The publish job has no compiler and never executes candidate binaries.
set -euo pipefail
trap 'echo "::error::Preview publication stopped at line $LINENO"' ERR
repo=dy2is/kepik
api="repos/$repo"
[[ $GITHUB_RUN_NUMBER =~ ^[1-9][0-9]*$ ]]
[[ $PREVIEW_BUILD_OFFSET =~ ^[1-9][0-9]*$ ]]
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["workspace"]["package"]["version"])')
tag="preview-$version.$((GITHUB_RUN_NUMBER + PREVIEW_BUILD_OFFSET))"
[[ $GITHUB_REPOSITORY == "$repo" && $GITHUB_REF == refs/heads/main ]]
[[ $tag =~ ^preview-[0-9]+\.[0-9]+\.[0-9]+\.[1-9][0-9]*$ ]]
cd preview
files=(Kepik-windows-x64.zip KepikSetup.exe kepik.exe kepik-desktop.exe kepik-daemon.exe kepik-tui.exe SHA256SUMS)
for file in "${files[@]}"; do
    gh attestation verify "$file" --repo "$repo" --source-digest "$GITHUB_SHA" \
      --signer-workflow "$repo/.github/workflows/preview.yml" --deny-self-hosted-runners
done
tr -d '\r' < SHA256SUMS | sha256sum -c --strict
# Workspace checks are a required dependency of the publish job. Never publish an
# older product tree or a commit that is no longer on main. The compare API
# truncates files at 300, so fail closed rather than trust a partial list.
# Prints "current" when the tree may be published, "superseded" when main moved
# with product changes. A superseded build is not an error: the newer commit's
# preview publishes the combined tree.
product_state() {
    local head
    head=$(gh api "$api/commits/main" --jq .sha)
    if [[ $head == "$GITHUB_SHA" ]]; then
        echo current
        return 0
    fi
    if gh api "$api/compare/$GITHUB_SHA...$head" | jq -e '
          .status=="ahead" and (.files|type=="array" and length<300) and
          all(.files[]; .status!="renamed" and
            (.filename|startswith("docs/") or test("^[^/]+[.]md$")))' >/dev/null; then
        echo current
    else
        echo superseded
    fi
}
if [[ $(product_state) == superseded ]]; then
    echo "::warning::preview superseded by a newer commit on main; nothing published"
    exit 0
fi
if gh api "$api/git/ref/tags/$tag" >/dev/null 2>&1; then
    echo "::error::Preview tag already exists"; exit 1
fi
# Generate real changelog notes from commits since the previous preview tag.
prev_tag=$(gh api "$api/releases?per_page=30" --jq '
  [.[] | select(.draft==false and (.tag_name | startswith("preview-"))) | .tag_name] | first // empty
')
notes_file=$(mktemp)
trap 'rm -f "$notes_file"; echo "::error::Preview publication stopped at line $LINENO"' ERR
python3 - "$repo" "$tag" "$GITHUB_SHA" "$prev_tag" "$notes_file" <<'PY'
import json, re, subprocess, sys

repo, tag, sha, prev_tag, out_path = sys.argv[1:6]
lines = []
commits = []
if prev_tag and prev_tag != tag:
    proc = subprocess.run(
        ["gh", "api", f"repos/{repo}/compare/{prev_tag}...{sha}"],
        capture_output=True, text=True, check=False,
    )
    if proc.returncode == 0:
        data = json.loads(proc.stdout)
        for c in reversed(data.get("commits", [])):
            msg = (c.get("commit", {}).get("message") or "").splitlines()[0].strip()
            short = (c.get("sha") or "")[:7]
            if msg and not msg.startswith("Merge "):
                commits.append((msg, short))

if not commits:
    proc = subprocess.run(
        ["git", "log", "-n", "10", "--no-merges", "--pretty=format:%s%x1f%h", sha],
        capture_output=True, text=True, check=False,
    )
    if proc.returncode == 0:
        for row in proc.stdout.splitlines():
            if "\x1f" in row:
                msg, short = row.split("\x1f", 1)
                if msg.strip():
                    commits.append((msg.strip(), short.strip()))

lines.append("### What's new")
lines.append("")
if commits:
    pat = re.compile(r"^[a-z]+(?:\(([^)]+)\))?:\s*(.+)$")
    for msg, short in commits[:20]:
        m = pat.match(msg)
        if m and m.group(1):
            scope = m.group(1).strip()
            desc = m.group(2).strip()
            lines.append(f"- **{scope}**: {desc} (`{short}`)")
        elif m:
            lines.append(f"- {m.group(2).strip()} (`{short}`)")
        else:
            lines.append(f"- {msg} (`{short}`)")
else:
    lines.append(f"- Maintenance preview build (`{sha[:7]}`).")

if prev_tag and prev_tag != tag:
    lines.append("")
    lines.append(f"[Full changelog](https://github.com/{repo}/compare/{prev_tag}...{tag})")

lines.append("")
lines.append("---")
lines.append("_Windows 10/11 x64 preview · SHA-256 verified with GitHub build provenance (unsigned)._")

with open(out_path, "w", encoding="utf-8") as f:
    f.write("\n".join(lines) + "\n")
PY

# A new tag is created only after the draft assets are verified.
gh release create "$tag" "${files[@]}" --draft --target "$GITHUB_SHA" --prerelease --latest=false \
    --title "Kepik · $tag" --notes-file "$notes_file"
rm -f "$notes_file"
trap 'echo "::error::Preview publication stopped at line $LINENO"' ERR
id=$(gh release view "$tag" --json databaseId --jq .databaseId)
draft=$(gh api "$api/releases/$id")
jq -e --arg tag "$tag" --arg commit "$GITHUB_SHA" \
  '.draft and .prerelease and .tag_name==$tag and .target_commitish==$commit and (.assets|length)==7' <<< "$draft"
for file in "${files[@]}"; do
    digest=$(sha256sum "$file" | cut -d' ' -f1)
    jq -e --arg f "$file" --arg d "sha256:$digest" \
      '[.assets[]|select(.name==$f and .state=="uploaded" and .digest==$d)]|length==1' <<< "$draft"
done
if [[ $(product_state) == superseded ]]; then
    # The draft and its tag point at a tree main has left behind: remove them so
    # no superseded prerelease is left dangling.
    gh api -X DELETE "$api/releases/$id" >/dev/null 2>&1 || true
    gh api -X DELETE "$api/git/refs/tags/$tag" >/dev/null 2>&1 || true
    echo "::warning::preview superseded while publishing; draft removed"
    exit 0
fi
gh api "$api/git/refs" -f ref="refs/tags/$tag" -f sha="$GITHUB_SHA" --silent
gh api -X PATCH "$api/releases/$id" -F draft=false -F prerelease=true -f make_latest=false \
    | jq -e 'select(.draft==false and .prerelease==true) | .html_url'
