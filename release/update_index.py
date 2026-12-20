"""Publish a small public update index after verified Windows releases."""

import datetime
import json
import os
import re
import subprocess
import time
import warnings


REPO = "dy2is/kepik"
BRANCH = "kepik-updates"
FILES = {"KepikSetup.exe", "kepik.exe", "kepik-daemon.exe", "kepik-tui.exe", "kepik-desktop.exe"}
VERSION = r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"


def version_key(release):
    tag = release["tag_name"]
    if tag.startswith("preview-"):
        match = re.fullmatch("preview-" + VERSION + r"\.([1-9][0-9]*)", tag)
        channel = "preview"
    elif not release["prerelease"]:
        match = re.fullmatch("v" + VERSION, tag)
        channel = "stable"
    else:
        match = re.fullmatch("v" + VERSION + r"-nightly\.([1-9][0-9]{7})\.(0|[1-9][0-9]*)", tag)
        channel = "nightly"
        if match:
            try:
                datetime.datetime.strptime(match[4], "%Y%m%d")
            except ValueError:
                return None
    if match and all(len(n) <= 20 and int(n) < 2**64 for n in match.groups()):
        return channel, tuple(int(n) for n in match.groups())
    return None


def public_record(release):
    assets = [
        {key: asset.get(key) for key in ("name", "state", "size", "digest")}
        for asset in release["assets"] if asset["name"] in FILES
    ]
    if len(assets) != len(FILES) or {a["name"] for a in assets} != FILES:
        raise ValueError("Incomplete or duplicate Windows assets")
    for asset in assets:
        if (asset["state"] != "uploaded" or not 0 < (asset["size"] or 0) <= 256 * 1024**2
                or not re.fullmatch("sha256:[0-9a-f]{64}", asset["digest"] or "")):
            raise ValueError("Missing or invalid asset metadata")
    return {
        "tag_name": release["tag_name"], "prerelease": release["prerelease"],
        "draft": False, "published_at": release["published_at"],
        "name": (release["name"] or "")[:120],
        "body": (release["body"] or "").encode()[:8192].decode(errors="ignore"),
        "assets": assets,
    }


def generate(pages, now):
    latest = {}
    skipped = False
    for page in pages:
        for release in page:
            if release["draft"] or not release["published_at"]:
                continue
            key = version_key(release)
            if not key:
                continue
            channel, version = key
            if channel in latest and version <= latest[channel][0]:
                continue
            try:
                latest[channel] = version, public_record(release)
            except ValueError as error:
                skipped = True
                warnings.warn(f"Skipping {release['tag_name']}: {error}")
    if skipped and not latest:
        raise ValueError("No complete Windows release to publish")
    records = [latest[channel][1] for channel in sorted(latest)]
    data = json.dumps({"schema": 1, "generated_at": now, "releases": records}, ensure_ascii=False)
    if len(data.encode()) > 128 * 1024:
        raise ValueError("Index exceeds the client size limit")
    return data


def api(path, method="GET", body=None, paginate=False):
    command = ["gh", "api", f"repos/{REPO}/{path}", "--method", method]
    if paginate:
        command.extend(["--paginate", "--slurp"])
    if body is not None:
        command.extend(["--input", "-"])
    result = subprocess.run(command, input=json.dumps(body).encode() if body else None,
                            stdout=subprocess.PIPE, check=True)
    return json.loads(result.stdout)


def publish(request):
    ref = f"refs/heads/{BRANCH}"
    refs = request(f"git/matching-refs/heads/{BRANCH}")
    head = next((r["object"]["sha"] for r in refs if r["ref"] == ref), None)
    if head:
        previous = request(f"git/commits/{head}")
        tree = request("git/trees/" + previous["tree"]["sha"])
        if tree["truncated"] or [item["path"] for item in tree["tree"]] != ["v1.json"]:
            raise ValueError("Refusing to replace an unrelated branch")
    content = generate(request("releases?per_page=100", paginate=True), int(time.time()))
    tree = request("git/trees", "POST", {"tree": [
        {"path": "v1.json", "type": "blob", "mode": "100644", "content": content}
    ]})
    commit = request("git/commits", "POST", {
        "message": "Refresh public Windows update index", "tree": tree["sha"],
        "parents": [head] if head else [],
    })
    if head:
        request(f"git/refs/heads/{BRANCH}", "PATCH", {"sha": commit["sha"], "force": False})
    else:
        request("git/refs", "POST", {"ref": ref, "sha": commit["sha"]})


if __name__ == "__main__":
    if os.getenv("GITHUB_REPOSITORY") != REPO or os.getenv("GITHUB_ACTIONS") != "true":
        raise SystemExit("Publication is restricted to Kepik CI")
    publish(api)
