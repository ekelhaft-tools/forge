"""Check the staged site's handoff, responsive layout and downloads in Chrome."""
import hashlib
import re
import sys
import threading
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from playwright.sync_api import sync_playwright


class Static(SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def check(browser, url, output):
    page = browser.new_page(permissions=["clipboard-read", "clipboard-write"])
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.on("response", lambda r: errors.append(r.url) if not r.ok else None)
    page.goto(url)
    for width in (1440, 1024, 820, 768, 390, 320):
        page.set_viewport_size({"width": width, "height": 900})
        assert page.evaluate("document.documentElement.scrollWidth") == width, width
        assert page.locator("h1").evaluate("e => Math.round(e.offsetHeight / parseFloat(getComputedStyle(e).lineHeight))") == 2, width
        if output and width in (1440, 390):
            page.screenshot(path=output / f"forge-{width}.png", full_page=True)
    page.locator("#copy-button").click()
    page.get_by_text("Prompt copied", exact=True).wait_for(timeout=3000)
    text = page.evaluate("navigator.clipboard.readText()")
    assert text == page.locator("#prompt").input_value() and "https://forge.ekelhaft.tools/ai-install.txt" in text
    page.evaluate("Object.defineProperty(navigator, 'clipboard', {value: null})")
    page.locator("#copy-button").click()
    assert page.locator("#prompt").is_visible()
    assert "forge execute player" in page.locator("#execute").inner_text()
    for name in ("dispatch", "checks", "handoff", "execute"):
        page.locator(f'[aria-controls="{name}"]').click()
        assert page.locator(f"#{name}").is_visible()
    assert "forge checks player --task T1" in page.locator("#checks").text_content()
    page.locator("summary").click()
    assert page.locator("details pre").is_visible()
    guide = page.request.get(url + "ai-install.txt")
    assert guide.ok and guide.headers["content-type"].startswith("text/plain")
    hashes = dict(re.findall(r"^([0-9a-f]{64})  (\S+)$", guide.text(), re.M))
    assert len(hashes) == 8 and "{{" not in guide.text()
    version = guide.text().splitlines()[0].split(" — ")[0]
    revision = guide.text().splitlines()[1]
    for name in ("changes.txt", "update.txt"):
        assert page.locator(f'a[href="{name}"]').is_visible()
        assert "https://forge.ekelhaft.tools/" + name in guide.text()
        response = page.request.get(url + name)
        assert response.ok and response.headers["content-type"].startswith("text/plain")
        body = response.text()
        assert "{{" not in body and body.startswith(version + " — ")
        assert body.splitlines()[1] == revision
        if name == "update.txt":
            assert hashes == dict(re.findall(r"^([0-9a-f]{64})  (\S+)$", body, re.M))
    downloads = page.locator("a[download]").evaluate_all("links => links.map(a => a.href)")
    assert len(set(downloads)) == 8
    for path in downloads:
        assert path.startswith(url + "releases/")
        response = page.request.get(path)
        assert response.ok, path
        if path.endswith("/SHA256SUMS"):
            assert response.text().strip() in guide.text()
        else:
            assert hashes[hashlib.sha256(response.body()).hexdigest()] == path.split("/")[-1]
    for name, marker in (("LICENSE-MIT.txt", "MIT License"),
                         ("LICENSE-APACHE.txt", "Apache License"),
                         (".well-known/security.txt", "Contact: mailto:security@")):
        assert page.locator(f'footer a[href="{name}"]').is_visible(), name
        response = page.request.get(url + name)
        assert response.ok and response.headers["content-type"].startswith("text/plain"), name
        assert marker in response.text(), name
    assert "Signed tag v" + version.removeprefix("FORGE ") in page.locator("#downloads").inner_text()
    for name in ("impressum/", "datenschutz/", "privacy/"):
        page.goto(url)
        page.locator(f'footer a[href="{name}"]').click()
        page.wait_for_url(url + name)
        for width in (1440, 390, 320):
            page.set_viewport_size({"width": width, "height": 900})
            assert page.evaluate("document.documentElement.scrollWidth") == width, (name, width)
            if output and width == 390:
                page.screenshot(path=output / f"forge-{name.strip('/')}-{width}.png", full_page=True)
        text = page.locator("main").inner_text()
        assert "Gregor Mayr" in text and "legal@ekelhaft.tools" in text, name
        assert page.locator(f'footer a[href="/{name}"]').is_visible(), name
    assert not errors, errors
    print("6 viewports, clipboard + fallback, examples, 3 agent guides, 8 downloads,"
          " licences, security.txt and 3 legal pages OK")


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3) or not __debug__:
        sys.exit("Run python3 tools/check-site.py SITE [SCREENSHOT_DIR] without -O")
    handler = partial(Static, directory=sys.argv[1])
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(channel="chrome")
        try:
            check(browser, f"http://127.0.0.1:{server.server_port}/",
                  Path(sys.argv[2]) if len(sys.argv) == 3 else None)
        finally:
            browser.close()
            server.shutdown()
