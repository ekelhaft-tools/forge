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
    # 304: the browser revalidated a cached file after a reload.
    page.on("response", lambda r: errors.append(f"{r.status} {r.url}") if not (r.ok or r.status == 304) else None)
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
    check_session(browser, page, url)
    page.locator("summary").click()
    assert page.locator("details pre").is_visible()
    guide = page.request.get(url + "ai-install.txt")
    assert guide.ok and guide.headers["content-type"].startswith("text/plain")
    hashes = dict(re.findall(r"^([0-9a-f]{64})  (\S+)$", guide.text(), re.M))
    assert len(hashes) == 10 and "{{" not in guide.text()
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
    assert len(set(downloads)) == 10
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
    check_docs(page, url, output)
    check_print(browser, url)
    assert not errors, errors
    print("6 viewports, clipboard + fallback, the demo session, 3 agent guides, 10 downloads,"
          " licences, security.txt, 3 legal pages, the field guide and print OK")


GATES = {"Brainstorm": "Pick option A", "Approve": "Approve the plan", "Hand off": "Merge the pull request"}


def check_session(browser, page, url):
    """The demo session steps through, waits at each human decision and works without script."""
    step, forward = page.locator(".sim-steps > li:visible"), page.locator(".sim-next")
    names = page.locator(".sim-steps > li").evaluate_all("nodes => nodes.map(n => n.dataset.name)")
    page.locator(".sim-rail button").first.click()  # picking a step stops the playback
    assert page.locator(".sim-play").inner_text() == "Play" and page.locator(".sim-back").is_disabled()
    for index, name in enumerate(names):
        assert step.count() == 1 and step.locator("h3").inner_text() == name
        assert page.locator('.sim-rail [aria-current="step"]').get_attribute("aria-label") == name
        shown = page.locator(".sim-log li:not(.later)").evaluate_all("nodes => nodes.map(n => Number(n.dataset.step))")
        assert shown and max(shown) <= index, name
        last = index == len(names) - 1
        assert forward.inner_text() == GATES.get(name, "Play again" if last else "Next"), name
        if not last:
            forward.click()
    assert page.locator(".sim-log li.later").count() == 0
    page.locator(".sim-back").click()
    assert step.locator("h3").inner_text() == names[-2]
    # Playback moves on by itself, but never past a decision.
    page.locator(".sim-rail button").nth(names.index("Validate")).click()
    page.locator(".sim-play").click()
    page.locator(".sim-steps .on h3", has_text="Approve").wait_for(timeout=15000)
    page.wait_for_timeout(6000)
    assert step.locator("h3").inner_text() == "Approve"
    with browser.new_context(java_script_enabled=False, viewport={"width": 1440, "height": 900}) as context:
        plain = context.new_page()
        plain.goto(url)
        assert plain.locator(".sim-steps > li:visible").count() == len(names) == 10
        assert plain.locator(".sim-log li:visible").count() == plain.locator(".sim-lanes g").count()
    with browser.new_context(reduced_motion="reduce") as context:
        still = context.new_page()
        still.goto(url)
        assert still.locator(".sim-play").inner_text() == "Play"


# Text that print leaves out on purpose, and what is wrong with the rest.
NOT_PRINTED = ".hint, .sim-rail, .pulse, .chapter .num, .picker > .label, .next-read"
PRINT_FAULTS = """skip => [...document.querySelectorAll("main :is(h1, h2, h3, p, li, dt, dd, td, pre, summary)")]
  .filter(e => !e.closest(skip) && e.textContent.trim())
  .filter(e => !e.checkVisibility({opacityProperty: true, visibilityProperty: true})
    || getComputedStyle(e).color.match(/\\d+/g).slice(0, 3).some(part => part > 128))
  .map(e => `${e.localName}: ${e.textContent.trim().slice(0, 40)}`)"""


def check_print(browser, url):
    """Print shows every step, fold and reveal in dark ink, even if nobody scrolled."""
    for name in ("", "docs/", "impressum/", "datenschutz/", "privacy/"):
        page = browser.new_page(viewport={"width": 680, "height": 900})  # A4 between its margins
        page.goto(url + name)
        page.emulate_media(media="print")
        faults = page.evaluate(PRINT_FAULTS, NOT_PRINTED)
        assert not faults, (name, len(faults), faults[:5])
        assert page.evaluate("document.documentElement.scrollWidth") <= 680, name
        page.close()


def check_docs(page, url, output):
    page.goto(url)
    page.set_viewport_size({"width": 1440, "height": 900})
    page.locator('header a[href="docs/"]').click()
    page.wait_for_url(url + "docs/")
    for width in (1440, 1024, 820, 768, 390, 320):
        page.set_viewport_size({"width": width, "height": 900})
        assert page.evaluate("document.documentElement.scrollWidth") == width, ("docs", width)
        assert page.locator(".rail a").first.is_visible(), ("docs rail", width)
        if output and width in (1440, 390):
            page.screenshot(path=output / f"forge-docs-{width}.png", full_page=True)
    page.set_viewport_size({"width": 1440, "height": 900})
    # The rail lists every chapter in order, under the number the chapter shows.
    rail = page.locator(".rail ol a").evaluate_all(
        "links => links.map(a => [a.hash.slice(1), a.querySelector('span').textContent])")
    chapters = page.locator(".chapter").evaluate_all(
        "nodes => nodes.map(n => [n.id, n.querySelector('.num').textContent])")
    assert rail == chapters and [n for _, n in rail] == [f"{i:02}" for i in range(len(rail))], (rail, chapters)
    assert all(page.locator(f"#{name} .label").first.inner_text().startswith(number) for name, number in rail)
    # Every site-relative link and asset on the guide resolves.
    for path in set(page.locator("[href^='/'], [src^='/']").evaluate_all(
            "nodes => nodes.map(n => (n.getAttribute('href') || n.getAttribute('src')).split('#')[0])")):
        assert page.request.get(url + path.lstrip("/")).ok, path
    # The picker rewrites every entry, path and install command for the chosen agent.
    assert page.locator('[data-pick="claude"]').get_attribute("aria-checked") == "true"
    assert page.locator('[data-entry="execute"]').first.inner_text() == "/forge-execute"
    page.locator('[data-pick="codex"]').click()
    assert page.locator('[data-pick="codex"]').get_attribute("aria-checked") == "true"
    assert {t for t in page.locator('[data-entry="execute"]').all_inner_texts()} == {"$forge-execute"}
    assert set(page.locator('[data-agent="dir"]').all_inner_texts()) == {".agents/"}
    assert "forge install codex --check" in page.locator("#install").inner_text()
    assert "openai.yaml" in page.locator('[data-agent="lock"]').inner_text()
    page.locator('[data-pick="codex"]').press("ArrowRight")
    assert page.locator('[data-pick="cursor"]').get_attribute("aria-checked") == "true"
    assert page.evaluate("document.activeElement.dataset.pick") == "cursor"
    # Copy buttons copy the block they sit on.
    page.locator("#install .code .copy").first.click()
    page.locator("#install .copy.done").wait_for(timeout=3000)
    assert "forge.ekelhaft.tools/ai-install.txt" in page.evaluate("navigator.clipboard.readText()")
    # The rail follows the chapter in view.
    page.locator('.rail a[href="#checks"]').click()
    page.wait_for_function("document.querySelector('.rail a[href=\"#checks\"]').getAttribute('aria-current') === 'location'")
    page.locator(".faq summary").first.click()
    assert "FORGE_BIN" in page.locator(".faq details[open]").inner_text()
    assert page.evaluate("localStorage.length + sessionStorage.length + document.cookie.length") == 0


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
