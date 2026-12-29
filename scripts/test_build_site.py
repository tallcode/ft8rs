"""The homepage must advertise only complete, published stable downloads."""

from copy import deepcopy
from html.parser import HTMLParser
import hashlib
import json
from pathlib import Path
import re
import tempfile
import unittest
from xml.etree import ElementTree

from build_site import build, release_values


def published_release(tag="v1.2.3"):
    base = "https://github.com/tallcode/ft8rs/releases"
    return {
        "tag_name": tag,
        "html_url": f"{base}/tag/{tag}",
        "draft": False,
        "prerelease": False,
        "published_at": "2026-10-29T13:08:03Z",
        "assets": [
            {
                "name": name,
                "state": "uploaded",
                "size": 123,
                "browser_download_url": f"{base}/download/{tag}/{name}",
            }
            for name in [
                "ft8rs-windows-x86_64.zip",
                "ft8rs-linux-x86_64.tar.gz",
                "SHA256SUMS.txt",
            ]
        ],
    }


class Links(HTMLParser):
    def __init__(self):
        super().__init__()
        self.links = []

    def handle_starttag(self, tag, attrs):
        if tag == "a":
            self.links.append(dict(attrs).get("href", ""))


class BuildSiteTests(unittest.TestCase):
    def test_version_and_all_downloads_belong_to_the_same_release(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            release = published_release()
            build(release, output)
            html = (output / "index.html").read_text(encoding="utf-8")
            self.assertIn("<strong>1.2.3</strong>", html)
            self.assertNotIn("$version", html)
            expected = []
            for asset in release["assets"]:
                expected.append(f"https://dl.ft8.rs/{release['tag_name']}/{asset['name']}")
                expected.append(asset["browser_download_url"])
            for page in ("index.html", "zh/index.html", "en/index.html"):
                with self.subTest(page=page):
                    links = Links()
                    page_html = (output / page).read_text(encoding="utf-8")
                    links.feed(page_html)
                    label = (
                        "Windows 64 位下载（ZIP）" if page.startswith("zh/")
                        else "Download for Windows 64-bit (ZIP)"
                    )
                    self.assertIn(f'<a href="{expected[0]}">{label}</a>', page_html)
                    downloads = [
                        url for url in links.links
                        if url.startswith("https://dl.ft8.rs/") or "/releases/download/" in url
                    ]
                    self.assertEqual(downloads, expected)
            self.assertTrue((output / "style.css").is_file())
            self.assertTrue((output / "synthetic.svg").is_file())
            self.assertTrue((output / "recording.svg").is_file())
            self.assertTrue((output / ".nojekyll").is_file())

    def test_latest_json_uses_the_same_published_archives_as_the_homepage(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            release = published_release()
            windows, linux, checksums = release["assets"]
            windows["digest"] = "sha256:" + "ab" * 32
            linux["digest"] = None
            linux["size"] = 456
            build(release, output)
            manifest = json.loads((output / "latest.json").read_text(encoding="utf-8"))
            self.assertEqual(manifest["schema_version"], 1)
            self.assertEqual(manifest["version"], "1.2.3")
            self.assertEqual(manifest["tag"], release["tag_name"])
            self.assertEqual(manifest["channel"], "stable")
            self.assertEqual(manifest["published_at"], release["published_at"])
            self.assertEqual(manifest["homepage"], "https://ft8.rs/")
            self.assertEqual(manifest["release_url"], release["html_url"])
            base = "https://dl.ft8.rs/v1.2.3/"
            self.assertEqual(manifest["checksums_url"], base + checksums["name"])
            assets = manifest["assets"]
            for platform, source in (("windows-x86_64", windows), ("linux-x86_64", linux)):
                asset = assets[platform]
                self.assertEqual(asset["filename"], source["name"])
                self.assertEqual(asset["size"], source["size"])
                self.assertEqual(asset["url"], base + source["name"])
                self.assertEqual(asset["github_url"], source["browser_download_url"])
            self.assertEqual(assets["windows-x86_64"]["sha256"], "ab" * 32)
            self.assertNotIn("sha256", assets["linux-x86_64"])

    def test_both_languages_share_release_and_have_manual_language_links(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            release = published_release()
            build(release, output)
            screenshot_urls = []
            for name in ("gui-screenshot.png", "cli-screenshot.png"):
                digest = hashlib.sha256((output / name).read_bytes()).hexdigest()[:8]
                screenshot_urls.append(f"{name}?v={digest}")
            for language, other in [("zh", "en"), ("en", "zh")]:
                html = (output / language / "index.html").read_text(encoding="utf-8")
                self.assertIn("<strong>1.2.3</strong>", html)
                self.assertIn(f'href="../{other}/"', html)
                nav = html.split("<nav", 1)[1].split("</nav>", 1)[0]
                self.assertIn('<a href="https://github.com/tallcode/ft8rs">GitHub</a>', nav)
                for url in screenshot_urls:
                    self.assertIn(f'src="../{url}"', html)
                self.assertRegex(html, r'href="\.\./style\.css\?v=[0-9a-f]{8}"')
                for chart in ("synthetic", "recording", "ft4-synthetic", "ft4-recording"):
                    digest = hashlib.sha256((output / f"{chart}.svg").read_bytes()).hexdigest()[:8]
                    self.assertIn(f'src="../{chart}.svg?v={digest}"', html)
                self.assertNotIn("<script", html)
                self.assertNotIn("$", html)
                for asset in release["assets"]:
                    self.assertIn(asset["browser_download_url"], html)
            self.assertIn('<html lang="zh-CN">', (output / "zh/index.html").read_text())
            self.assertIn('<html lang="en">', (output / "en/index.html").read_text())
            fallback = (output / "index.html").read_text()
            for url in screenshot_urls:
                self.assertIn(f'src="{url}"', fallback)
            self.assertIn('src="language.js"', fallback)
            self.assertTrue((output / "language.js").is_file())

    def test_sitemap_and_robots_are_published_at_the_site_root(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            build(published_release(), output)
            sitemap = ElementTree.parse(output / "sitemap.xml")
            urls = sitemap.findall(".//{http://www.sitemaps.org/schemas/sitemap/0.9}loc")
            self.assertCountEqual([url.text for url in urls], ["https://ft8.rs/en/", "https://ft8.rs/zh/"])
            robots = (output / "robots.txt").read_text()
            self.assertIn("Sitemap: https://ft8.rs/sitemap.xml", robots.splitlines())

    def test_recording_table_counts_only_reference_matches_and_known_errors(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            build(published_release(), output)
            headers = {
                "zh": ["模式", "总数", "参考命中", "已知误码"],
                "en": ["Mode", "Total", "Reference matches", "Known errors"],
            }
            for language, expected in headers.items():
                with self.subTest(language=language):
                    html = (output / language / "index.html").read_text(encoding="utf-8")
                    table = re.search(r'<table class="comparison-table">(.*?)</table>', html, re.S)
                    self.assertIsNotNone(table)
                    self.assertEqual(re.findall(r'<th scope="col">([^<]+)</th>', table[1]), expected)
                    rows = re.findall(r'<tr><th scope="row">([^<]+)</th>(.*?)</tr>', table[1])
                    modes = ["WSJT-X", "WSJT-X+", "JTDX", "Hybrid", "Hybrid + NN"]
                    self.assertEqual([name for name, _ in rows], modes)
                    totals = []
                    for _, row in rows:
                        total, matches, errors = map(int, re.findall(r"<td>(\d+)</td>", row))
                        self.assertEqual(total, matches + errors)
                        totals.append(total)
                    self.assertNotIn('<h3 id="ft4">', html)
                    for chart in ("synthetic", "recording", "ft4-synthetic", "ft4-recording"):
                        svg = ElementTree.parse(output / f"{chart}.svg")
                        labels = svg.findall(".//{*}text[@class='label']")
                        values = svg.findall(".//{*}text[@class='value']")
                        expected_modes = modes[:-1] + ["Hybrid + exp"] if chart.startswith("ft4-") else modes
                        self.assertEqual([label.text for label in labels], expected_modes)
                        self.assertEqual(len(values), len(labels))
                        if chart == "synthetic":
                            self.assertEqual([int(v.text) for v in values], [50, 66, 30, 118, 124])
                        if chart == "recording":
                            self.assertEqual([int(v.text) for v in values], totals)
                        if chart.startswith("ft4-"):
                            counts, scale = {
                                "ft4-synthetic": ([82, 84, 72, 100, 213], 237),
                                "ft4-recording": ([222, 225, 224, 236, 248], 300),
                            }[chart]
                            self.assertEqual([int(v.text) for v in values], counts)
                            bars = svg.findall(".//{*}g/{*}rect")[-len(counts):]
                            self.assertEqual(len(bars), len(counts))
                            for bar, count in zip(bars, counts):
                                self.assertAlmostEqual(float(bar.get("width")), 450 * count / scale, delta=0.05)
                            image = re.search(rf'<img src="[^"]*/{chart}\.svg[^"]*"[^>]*alt="([^"]+)"', html)
                            self.assertIsNotNone(image)
                            for count in counts:
                                self.assertRegex(image[1], rf"(?<!\d){count}(?!\d)")

    def test_unpublished_and_prerelease_versions_cannot_replace_existing_page(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            build(published_release(), output)
            previous = (output / "index.html").read_bytes()
            previous_manifest = (output / "latest.json").read_bytes()
            invalid = [
                {"draft": True},
                {"prerelease": True},
                {"published_at": None},
                {"tag_name": "v1.3.0-rc.1"},
                {"tag_name": "v0.0.0-dev.31.g97e82bd12345"},
                {"tag_name": "main"},
            ]
            for fields in invalid:
                with self.subTest(fields=fields), self.assertRaises(ValueError):
                    build({**published_release(), **fields}, output)
                self.assertEqual((output / "index.html").read_bytes(), previous)
                self.assertEqual((output / "latest.json").read_bytes(), previous_manifest)

    def test_missing_incomplete_or_ambiguous_downloads_block_publication(self):
        for index in range(3):
            for failure in ["missing", "uploading", "empty", "duplicate"]:
                release = published_release()
                if failure == "missing":
                    release["assets"].pop(index)
                elif failure == "uploading":
                    release["assets"][index]["state"] = "starter"
                elif failure == "empty":
                    release["assets"][index]["size"] = 0
                else:
                    release["assets"].append(deepcopy(release["assets"][index]))
                with self.subTest(index=index, failure=failure), self.assertRaises(ValueError):
                    release_values(release)

    def test_wrong_repository_or_version_download_is_rejected(self):
        for field in ["html_url", "browser_download_url"]:
            for old, new in [("tallcode", "other-owner"), ("v1.2.3", "v1.2.2")]:
                release = published_release()
                item = release if field == "html_url" else release["assets"][0]
                item[field] = item[field].replace(old, new)
                with self.subTest(field=field, new=new), self.assertRaises(ValueError):
                    release_values(release)

    def test_build_metadata_is_not_a_prerelease_and_encoded_urls_are_supported(self):
        release = published_release("v1.2.3+build-4")
        release["html_url"] = release["html_url"].replace("+", "%2B")
        self.assertEqual(release_values(release)["version"], "1.2.3+build-4")
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            build(release, output)
            html = (output / "index.html").read_text(encoding="utf-8")
            self.assertNotIn("https://dl.ft8.rs/", html)
            manifest = json.loads((output / "latest.json").read_text(encoding="utf-8"))
            self.assertEqual(manifest["release_url"], release["html_url"])
            for asset in manifest["assets"].values():
                self.assertEqual(asset["url"], asset["github_url"])
            self.assertEqual(manifest["checksums_url"], release["assets"][2]["browser_download_url"])
            for asset in release["assets"]:
                self.assertIn(asset["browser_download_url"], html)


if __name__ == "__main__":
    unittest.main()
