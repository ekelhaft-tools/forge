// Field guide: agent picker, copy buttons, chapter tracking. No storage, no network.
const FILES = "twelve files in all";
const AGENTS = {
  opencode: { name: "OpenCode", entry: "/", dir: ".opencode/", home: "~/.config/opencode/",
    lock: "OpenCode runs commands only when you type them." },
  claude: { name: "Claude Code", entry: "/", dir: ".claude/", home: "~/.claude/",
    lock: "Claude Code commands carry `disable-model-invocation`, so the model never runs them on its own." },
  codex: { name: "Codex", entry: "$", dir: ".agents/", home: "~/.agents/",
    files: "fourteen files in all: Codex also gets an `agents/openai.yaml` beside the execute and abort skills",
    lock: "FORGE adds `agents/openai.yaml` with `allow_implicit_invocation: false` beside both skills, so Codex waits for you." },
  cursor: { name: "Cursor", entry: "/", dir: ".cursor/", home: "~/.cursor/",
    lock: "Both skills set `disable-model-invocation`, so Cursor loads them only when you type them." },
  gemini: { name: "Gemini CLI", entry: "/", dir: ".gemini/", home: "~/.gemini/",
    lock: "Gemini CLI runs custom commands only when you type them." },
  antigravity: { name: "Antigravity CLI", entry: "/", dir: ".agents/", home: "~/.gemini/config/",
    lock: "Both skills set `disable-model-invocation`, and their descriptions tell the model to wait for you." },
  copilot: { name: "GitHub Copilot", entry: "/", dir: ".github/", home: "~/.copilot/",
    lock: "Both skills set `disable-model-invocation`, so Copilot runs them only when you type them." },
  kiro: { name: "Kiro", entry: "/", dir: ".kiro/", home: "~/.kiro/",
    lock: "Kiro has no switch for this, so both skill descriptions tell the model to wait until you ask." },
};

// Render `code` spans from the constant strings above without innerHTML.
function rich(target, text) {
  target.replaceChildren(...text.split("`").map((part, i) => {
    if (i % 2 === 0) return document.createTextNode(part);
    const code = document.createElement("code");
    code.textContent = part;
    return code;
  }));
}

const radios = [...document.querySelectorAll("[data-pick]")];
function pick(id, focus) {
  const agent = AGENTS[id];
  for (const radio of radios) {
    const on = radio.dataset.pick === id;
    radio.setAttribute("aria-checked", String(on));
    radio.tabIndex = on ? 0 : -1;
    if (on && focus) radio.focus();
  }
  for (const el of document.querySelectorAll("[data-entry]")) el.textContent = `${agent.entry}forge-${el.dataset.entry}`;
  for (const el of document.querySelectorAll("[data-agent]")) {
    const key = el.dataset.agent;
    if (key === "lock") rich(el, agent.lock);
    else if (key === "files") rich(el, agent.files ?? FILES);
    else el.textContent = key === "id" ? id : agent[key];
  }
}
radios.forEach((radio, index) => {
  radio.addEventListener("click", () => pick(radio.dataset.pick));
  radio.addEventListener("keydown", (event) => {
    const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
    if (!step) return;
    event.preventDefault();
    pick(radios[(index + step + radios.length) % radios.length].dataset.pick, true);
  });
});
pick("claude");

// Tint Markdown samples: headings, field names, inline code and table rules.
// Built from text nodes, so the copied text stays exactly what is shown.
function span(cls, text) {
  const el = document.createElement("span");
  el.className = cls;
  el.textContent = text;
  return el;
}
for (const pre of document.querySelectorAll("pre[data-lang=md]")) {
  const out = [];
  pre.textContent.split("\n").forEach((line, index) => {
    if (index) out.push("\n");
    if (/^#/.test(line)) return out.push(span("md-h", line));
    if (/^```|^\|[\s|-]+\|$/.test(line)) return out.push(span("md-p", line));
    for (const part of line.split(/(\*\*[^*]+\*\*|`[^`]+`|^- |\|)/)) {
      if (!part) continue;
      if (part.startsWith("**")) out.push(span("md-k", part));
      else if (part.startsWith("`")) out.push(span("md-c", part));
      else if (part === "- " || part === "|") out.push(span("md-p", part));
      else out.push(part);
    }
  });
  pre.replaceChildren(...out);
}

// Copy buttons on every block marked data-copy.
for (const pre of document.querySelectorAll("pre[data-copy]")) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "copy";
  button.innerHTML = '<svg class="icon" aria-hidden="true"><use href="#copy"/></svg><span>Copy</span>';
  const label = button.querySelector("span");
  let reset;
  button.addEventListener("click", async () => {
    clearTimeout(reset);
    try {
      await navigator.clipboard.writeText(pre.innerText.trim());
      label.textContent = "Copied";
    } catch {
      getSelection().selectAllChildren(pre);
      label.textContent = "Press ⌘C";
    }
    button.classList.add("done");
    reset = setTimeout(() => { label.textContent = "Copy"; button.classList.remove("done"); }, 2200);
  });
  const bar = pre.parentElement.querySelector(".code-bar");
  (bar || pre.parentElement).append(button);
}

// Mark the chapter being read in the rail.
const links = new Map([...document.querySelectorAll(".rail a[href^='#']")].map((a) => [a.hash.slice(1), a]));
const rail = document.querySelector(".rail nav");
const seen = new IntersectionObserver((entries) => {
  for (const entry of entries) {
    if (!entry.isIntersecting) continue;
    const link = links.get(entry.target.id);
    for (const other of links.values()) other.removeAttribute("aria-current");
    if (!link) continue;
    link.setAttribute("aria-current", "location");
    if (rail.scrollWidth > rail.clientWidth) {
      rail.scrollTo({ left: link.offsetLeft - (rail.clientWidth - link.offsetWidth) / 2, behavior: "smooth" });
    }
  }
}, { rootMargin: "-35% 0px -60% 0px" });
for (const id of links.keys()) {
  const section = document.getElementById(id);
  if (section) seen.observe(section);
}

// Draw the worktree lanes once they scroll into view, and fill the lifecycle
// line up to the step being read. motion.js decides whether anything moves.
if (MOTION) {
  const lanes = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (entry.isIntersecting) {
        entry.target.classList.add("seen");
        lanes.unobserve(entry.target);
      }
    }
  }, { threshold: .4 });
  for (const svg of document.querySelectorAll(".lanes")) lanes.observe(svg);

  const flow = document.querySelector(".flow");
  const nodes = [...flow.querySelectorAll(".node")];
  let queued = false;
  const fill = () => {
    queued = false;
    const reading = innerHeight * .62;
    const box = flow.getBoundingClientRect();
    flow.style.setProperty("--fill", Math.min(1, Math.max(0, (reading - box.top) / box.height)).toFixed(4));
    for (const node of nodes) node.classList.toggle("lit", node.getBoundingClientRect().top < reading);
  };
  const later = () => { if (!queued) { queued = true; requestAnimationFrame(fill); } };
  addEventListener("scroll", later, { passive: true });
  addEventListener("resize", later);
  fill();
}
