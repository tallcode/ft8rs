#!/usr/bin/env python3
"""Render the static homepage and latest.json from one published GitHub release."""

import argparse
from datetime import datetime, timezone
import hashlib
from html import escape
import json
from pathlib import Path
import re
import shutil
from string import Template
from urllib.parse import unquote, urlsplit

from package_release import SEMVER


ROOT = Path(__file__).resolve().parents[1]
SITE = ROOT / "site"
LOGO = ROOT / "crates" / "ft8rs-gui" / "assets" / "ft8rs.png"
SCREENSHOTS = {
    "gui": SITE / "gui-screenshot.png",
    "cli": SITE / "cli-screenshot.png",
}
DOWNLOADS = {
    "windows": "ft8rs-windows-x86_64.zip",
    "linux": "ft8rs-linux-x86_64.tar.gz",
    "checksums": "SHA256SUMS.txt",
}
CHARTS = ("synthetic", "recording", "ft4-synthetic", "ft4-recording")


def checked_url(url, path):
    parsed = urlsplit(url)
    if (
        parsed.scheme != "https"
        or parsed.netloc != "github.com"
        or unquote(parsed.path) != f"/tallcode/ft8rs/{path}"
        or parsed.query
        or parsed.fragment
    ):
        raise ValueError(f"unexpected release URL: {url}")
    return url


def release_values(release):
    tag = release["tag_name"]
    if not tag.startswith("v") or not SEMVER.fullmatch(tag[1:]):
        raise ValueError("homepage requires a v-prefixed SemVer release")
    if release["draft"] or release["prerelease"] or not release["published_at"]:
        raise ValueError("homepage requires a successfully published stable release")
    if "-" in tag[1:].split("+", 1)[0]:
        raise ValueError("prerelease versions must not update the homepage")
    release_url = checked_url(release["html_url"], f"releases/tag/{tag}")

    def download(name):
        matches = [asset for asset in release["assets"] if asset["name"] == name]
        if len(matches) != 1 or matches[0]["state"] != "uploaded" or matches[0]["size"] <= 0:
            raise ValueError(f"missing or incomplete release asset: {name}")
        asset = matches[0]
        github_url = checked_url(asset["browser_download_url"], f"releases/download/{tag}/{name}")
        # Only vX.Y.Z works on the mirror. Tags with build metadata use GitHub directly.
        result = {
            "filename": name,
            "size": asset["size"],
            "url": github_url if "+" in tag else f"https://dl.ft8.rs/{tag}/{name}",
            "github_url": github_url,
        }
        digest = asset.get("digest")
        if digest and re.fullmatch(r"sha256:[0-9a-fA-F]{64}", digest):
            result["sha256"] = digest.split(":", 1)[1].lower()
        return result

    published = datetime.fromisoformat(release["published_at"].replace("Z", "+00:00"))
    return {
        "version": tag[1:],
        "tag": tag,
        "published_at": release["published_at"],
        "published_date": published.astimezone(timezone.utc).strftime("%Y-%m-%d %H:%M"),
        "release_url": release_url,
        "downloads": {key: download(name) for key, name in DOWNLOADS.items()},
    }


def latest_manifest(data):
    downloads = data["downloads"]
    return {
        "schema_version": 1,
        "version": data["version"],
        "tag": data["tag"],
        "channel": "stable",
        "published_at": data["published_at"],
        "homepage": "https://ft8.rs/",
        "release_url": data["release_url"],
        "assets": {
            "windows-x86_64": downloads["windows"],
            "linux-x86_64": downloads["linux"],
        },
        "checksums_url": downloads["checksums"]["url"],
    }


def build(release, output):
    data = release_values(release)
    manifest = json.dumps(latest_manifest(data), ensure_ascii=False, indent=2)
    values = {
        key: escape(data[key], quote=True)
        for key in ("version", "published_at", "published_date", "release_url")
    }
    for key, asset in data["downloads"].items():
        values[f"{key}_url"] = escape(asset["url"], quote=True)
        values[f"{key}_github"] = ""
        if asset["url"] != asset["github_url"]:
            github_url = escape(asset["github_url"], quote=True)
            name = escape(asset["filename"], quote=True)
            values[f"{key}_github"] = (
                f' ·&nbsp;<a href="{github_url}" aria-label="GitHub ({name})">GitHub</a>'
            )
    values["style_version"] = hashlib.sha256((SITE / "style.css").read_bytes()).hexdigest()[:8]
    values["logo_version"] = hashlib.sha256(LOGO.read_bytes()).hexdigest()[:8]
    for interface, screenshot in SCREENSHOTS.items():
        values[f"{interface}_screenshot_version"] = hashlib.sha256(screenshot.read_bytes()).hexdigest()[:8]
    for chart in CHARTS:
        key = chart.replace("-", "_")
        values[f"{key}_version"] = hashlib.sha256((SITE / f"{chart}.svg").read_bytes()).hexdigest()[:8]
    templates = {
        language: Template((SITE / f"{language}.html").read_text(encoding="utf-8"))
        for language in ("zh", "en")
    }
    output.mkdir(parents=True, exist_ok=True)
    for language, template in templates.items():
        directory = output / language
        directory.mkdir(exist_ok=True)
        html = template.substitute(values, asset_prefix="../", language_prefix="../")
        (directory / "index.html").write_text(html, encoding="utf-8")
    # Full English fallback remains usable when JavaScript is disabled. Only the
    # root entry redirects; explicit language URLs never redirect visitors back.
    fallback = templates["en"].substitute(values, asset_prefix="", language_prefix="")
    fallback = fallback.replace("</head>", '  <script src="language.js" defer></script>\n  </head>')
    (output / "index.html").write_text(fallback, encoding="utf-8")
    shutil.copy2(SITE / "style.css", output / "style.css")
    shutil.copy2(LOGO, output / LOGO.name)
    for screenshot in SCREENSHOTS.values():
        shutil.copy2(screenshot, output / screenshot.name)
    shutil.copy2(SITE / "language.js", output / "language.js")
    for chart in CHARTS:
        shutil.copy2(SITE / f"{chart}.svg", output / f"{chart}.svg")
    for filename in ("robots.txt", "sitemap.xml"):
        shutil.copy2(SITE / filename, output / filename)
    (output / ".nojekyll").touch()
    (output / "latest.json").write_text(manifest + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", type=Path, required=True, help="GitHub REST release JSON")
    parser.add_argument("--tag", required=True, help="Expected tag from the successful release job")
    parser.add_argument("--output", type=Path, default=Path("dist/site"))
    args = parser.parse_args()
    release = json.loads(args.release.read_text(encoding="utf-8"))
    if release["tag_name"] != args.tag:
        parser.error("release metadata does not match the requested tag")
    build(release, args.output)
    print(f"Homepage built at {args.output}")


if __name__ == "__main__":
    main()
