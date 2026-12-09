"""Check the built site, local links and runnable snippets without outside requests."""

from html.parser import HTMLParser
import json
from pathlib import Path
import re
import subprocess
import sys
from urllib.parse import unquote, urljoin, urlsplit


ROOT = Path(__file__).resolve().parents[2]
DIST = ROOT / "docs/.vitepress/dist"
VERSION = (ROOT / "VERSION").read_text().strip()
SITE = "https://connekt.mobra.dev"


class Page(HTMLParser):
    def __init__(self, path):
        super().__init__()
        self.ids = set()
        self.links = set()
        self.html = path.read_text()
        self.feed(self.html)

    def handle_starttag(self, tag, attrs):
        for name, value in attrs:
            if name == "id":
                self.ids.add(value)
            elif name in ("href", "src", "poster") and value:
                self.links.add(value)


def route(path):
    path = path.removesuffix(".html")
    return path[:-5] if path.endswith("/index") else path


pages = {route("/" + p.relative_to(DIST).as_posix()): Page(p)
         for p in DIST.rglob("*.html") if p.name != "404.html"}
if "/" not in pages:
    sys.exit("Build the VitePress site before checking it.")

errors = []
for action in ("stream", "file"):
    if not re.search(rf'<button\b[^>]*\bid="ck-op-{action}"[^>]*>\s*{action.title()}\s*</button>', pages["/"].html):
        errors.append(f"Homepage needs a separate {action.title()} example tab")

for name, page in pages.items():
    if f"v{VERSION}" not in page.html:
        errors.append(f"{name}: missing v{VERSION} navigation")
    for href in page.links:
        url = urlsplit(urljoin(SITE + name, href))
        if url.hostname != "connekt.mobra.dev":
            continue
        target = route(unquote(url.path))
        if target in pages:
            if url.fragment and unquote(url.fragment) not in pages[target].ids:
                errors.append(f"{name}: unknown anchor {href}")
        elif not (DIST / target.lstrip("/")).is_file():
            errors.append(f"{name}: missing {href}")

if "--release" in sys.argv:
    home = pages["/"].html
    if f"v{VERSION} preview" in home or "have not been published yet" in home:
        errors.append("Release site still displays a preview notice")
    for link in ("www.npmjs.com/package/@connekt/hub", "www.npmjs.com/package/@connekt/client",
                 "pypi.org/project/connekt-hub/", "crates.io/crates/connekt-hub",
                 "central.sonatype.com/artifact/dev.mobra/connekt-client"):
        if f'https://{link}"' not in home:
            errors.append(f"Release navigation is missing {link}")

examples = 0
sources = [ROOT / "README.md", ROOT / "server/README.md", ROOT / "clients/js/hub/README.md", *ROOT.glob("clients/*/README.md"),
           *ROOT.glob("docs/*.md"), *ROOT.glob("docs/guide/*.md"), *ROOT.glob("docs/sdks/*.md")]
for path in sources:
    for lang, code in re.findall(r"^```(js|python|json)\b[^\n]*\n(.*?)^```", path.read_text(), re.M | re.S):
        examples += 1
        if lang == "js":
            result = subprocess.run(["node", "--input-type=module", "--check"], input=code, text=True)
            if result.returncode:
                errors.append(f"{path}: invalid JavaScript example")
        elif lang == "python":
            compile(code, str(path), "exec")
        else:
            json.loads(code)

if errors:
    sys.exit("\n".join(errors))
print(f"OK: {len(pages)} pages, local links, anchors, assets and {examples} examples for v{VERSION}.")
