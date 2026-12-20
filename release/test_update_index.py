import json
import unittest

from update_index import FILES, generate, publish


def fixture(tag, prerelease=True):
    return {
        "tag_name": tag, "prerelease": prerelease, "name": tag, "body": "Hello",
        "draft": False, "published_at": "2027-01-03T00:00:00Z",
        "assets": [{"name": name, "size": 20, "digest": "sha256:" + "a" * 64,
                    "state": "uploaded", "url": "excluded"} for name in sorted(FILES)],
    }


class PublicIndex(unittest.TestCase):
    def test_channels_pages_and_drafts(self):
        pages = [[fixture("preview-4.9.9.999"), fixture("preview-4.10.0.99"),
                  fixture("v5.0.0", False), fixture("v5.0.1-nightly.20270101.9")],
                 [fixture("preview-4.10.0.100"), fixture("v5.0.1-nightly.20270101.10"),
                  fixture("v6.0.0-nightly.20270230.1"), fixture("v6.0.0-nightly.09991201.1"),
                  fixture("v6.0.0"),
                  fixture("preview-7.0.0.01"), fixture("preview-8.0.0.1") | {"draft": True}]]
        result = json.loads(generate(pages, 100))
        self.assertEqual(result["schema"], 1)
        self.assertEqual(result["generated_at"], 100)
        self.assertEqual([r["tag_name"] for r in result["releases"]],
                         ["v5.0.1-nightly.20270101.10", "preview-4.10.0.100", "v5.0.0"])
        self.assertNotIn("excluded", str(result))

    def test_incomplete_upload_does_not_hide_other_updates(self):
        broken = fixture("preview-4.1.0.102")
        broken["assets"].pop()
        complete = fixture("preview-4.1.0.101")
        stable = fixture("v4.0.1", False)
        for pages in ([[broken], [stable, complete]], [[stable, complete], [broken]]):
            with self.assertWarnsRegex(UserWarning, "Skipping preview-4.1.0.102"):
                records = json.loads(generate(pages, 100))["releases"]
            self.assertEqual([r["tag_name"] for r in records], ["preview-4.1.0.101", "v4.0.1"])

    def test_preview_tag_stays_on_preview_even_without_github_prerelease_flag(self):
        result = json.loads(generate([[fixture("preview-4.2.0.103", False)]], 100))
        self.assertEqual([r["tag_name"] for r in result["releases"]], ["preview-4.2.0.103"])

    def test_bad_assets_block_publication(self):
        for change in ({"state": "new"}, {"digest": None}, {"size": 0}, {"name": "other"}):
            release = fixture("preview-1.0.0.1")
            release["assets"][0].update(change)
            with self.assertWarns(UserWarning), self.assertRaises(ValueError):
                generate([[release]], 100)

    def test_creation_fast_forward_and_unrelated_branch(self):
        for existing in (None, "v1.json", "other"):
            writes = []

            def request(path, method="GET", body=None, paginate=False):
                if method != "GET":
                    writes.append((path, method, body))
                    return {"sha": "new"}
                if path.startswith("git/matching-refs"):
                    return [{"ref": "refs/heads/kepik-updates", "object": {"sha": "old"}}] if existing else []
                if path == "git/commits/old":
                    return {"tree": {"sha": "base"}}
                if path == "git/trees/base":
                    return {"tree": [{"path": existing}], "truncated": False}
                self.assertEqual(path, "releases?per_page=100")
                self.assertTrue(paginate)
                return [[fixture("preview-1.0.0.8")]]

            if existing == "other":
                with self.assertRaises(ValueError):
                    publish(request)
                self.assertFalse(writes)
                continue
            publish(request)
            self.assertEqual(writes[1][2]["parents"], ["old"] if existing else [])
            if existing:
                self.assertEqual(writes[2], ("git/refs/heads/kepik-updates", "PATCH",
                                             {"sha": "new", "force": False}))
            else:
                self.assertEqual(writes[2], ("git/refs", "POST",
                                             {"ref": "refs/heads/kepik-updates", "sha": "new"}))
