const copy = document.querySelector("#copy-button");
const prompt = document.querySelector("#prompt");
const feedback = document.querySelector("#feedback");
copy.hidden = false;
let reset;
copy.addEventListener("click", async () => {
  clearTimeout(reset);
  try {
    await navigator.clipboard.writeText(prompt.value);
    prompt.hidden = true;
    copy.querySelector("span").textContent = "Prompt copied";
    feedback.textContent = "Ready to paste into your coding agent.";
    reset = setTimeout(() => {
      copy.querySelector("span").textContent = "Copy install prompt";
      feedback.textContent = "Paste the prompt into your coding agent.";
    }, 3500);
  } catch {
    copy.querySelector("span").textContent = "Copy install prompt";
    prompt.hidden = false;
    prompt.focus();
    prompt.select();
    feedback.textContent = "Copy the selected prompt and paste it into your coding agent.";
  }
});

const choices = document.querySelectorAll(".choices button");
for (const choice of choices) {
  choice.addEventListener("click", () => {
    for (const other of choices) {
      other.setAttribute("aria-pressed", String(other === choice));
      document.getElementById(other.getAttribute("aria-controls")).hidden = other !== choice;
    }
  });
}

// Terminals replay their example as if typed. While the workflow terminal is
// in view it steps through the examples until someone picks one.
if (MOTION) {
  const typed = (pre) => {
    const lines = [document.createElement("span")];
    for (const node of [...pre.childNodes]) {
      if (node.nodeType !== Node.TEXT_NODE) { lines.at(-1).append(node); continue; }
      node.textContent.split("\n").forEach((part, index) => {
        if (index) lines.push(document.createElement("span"));
        if (part) lines.at(-1).append(part);
      });
    }
    lines.forEach((line, index) => { line.className = "ln"; line.style.setProperty("--i", index); });
    pre.style.setProperty("--n", lines.length);
    pre.style.setProperty("--c", lines[0].textContent.length);
    pre.replaceChildren(...lines.flatMap((line, index) => (index ? ["\n", line] : [line])));
  };
  const play = (pre) => {
    pre.classList.remove("play");
    void pre.offsetWidth;
    pre.classList.add("play");
  };
  for (const pre of document.querySelectorAll(".terminal pre")) typed(pre);
  for (const choice of choices) {
    choice.addEventListener("click", (event) => {
      if (event.isTrusted) choices[0].closest(".terminal").dataset.picked = "";
      play(document.getElementById(choice.getAttribute("aria-controls")));
    });
  }
  let cycle;
  const seen = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      const terminal = entry.target;
      const choiceList = [...terminal.querySelectorAll(".choices button")];
      clearInterval(cycle);
      if (!entry.isIntersecting) continue;
      play(terminal.querySelector("pre:not([hidden])"));
      if (!choiceList.length) { seen.unobserve(terminal); continue; }
      cycle = setInterval(() => {
        if ("picked" in terminal.dataset || terminal.matches(":hover, :focus-within")) return;
        const current = choiceList.findIndex((choice) => choice.getAttribute("aria-pressed") === "true");
        choiceList[(current + 1) % choiceList.length].click();
      }, 7000);
    }
  }, { threshold: 0.35 });
  for (const terminal of document.querySelectorAll(".terminal")) seen.observe(terminal);

  // Pulse: a made-up hour of one session, drifting left. Fixed seed, so every
  // visit shows the same hour. Lanes are parallel claims, as in analytics.
  const pulse = document.querySelector(".pulse");
  if (pulse) {
    let seed = 7;
    const random = () => ((seed = (seed * 16807) % 2147483647) - 1) / 2147483646;
    const marks = [];
    const free = [0, 0, 0];
    let at = 2;
    // Whole tasks only, and none past the end, so the two copies join seamlessly.
    for (let task = 0; ; task++) {
      const lane = free.indexOf(Math.min(...free));
      const start = Math.max(at, free[lane]) + 1 + random() * 3;
      const work = 7 + random() * 9;
      const own = [{ kind: "bar", at: start, lane, width: work }, { kind: "claim", at: start, lane }];
      let end = start + work;
      if (task === 2 || task === 6) { own.push({ kind: "fail", at: end, lane }); end += 3 + random() * 3; }
      own.push({ kind: "submit", at: end, lane });
      if (task === 4) { own.push({ kind: "changes", at: end + 2, lane }); end += 5; own.push({ kind: "submit", at: end, lane }); }
      own.push({ kind: "review", at: end + 2 + random() * 2, lane });
      own.push({ kind: "merge", at: end + 5 + random() * 2, lane });
      if (own.at(-1).at > 98) break;
      marks.push(...own);
      free[lane] = end + 7;
      at = start + 4 + random() * 5;
    }
    const drift = pulse.querySelector(".drift");
    for (const copy of [0, 50]) {
      for (const { kind, at: start, lane, width } of marks) {
        const el = document.createElement("i");
        el.className = `m-${kind}`;
        el.style.left = `${copy + start / 2}%`;
        el.style.setProperty("--lane", lane);
        if (width) el.style.width = `${width / 2}%`;
        drift.append(el);
      }
    }
    pulse.hidden = false;
  }
}

// Numbers count up once when they come into view.
if (MOTION) {
  const counted = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      counted.unobserve(entry.target);
      const goal = Number(entry.target.dataset.count);
      const start = performance.now();
      const step = (now) => {
        const t = Math.min(1, (now - start) / 1100);
        entry.target.textContent = String(Math.round(goal * (1 - (1 - t) ** 3)));
        if (t < 1) requestAnimationFrame(step);
      };
      requestAnimationFrame(step);
    }
  }, { threshold: 0.6 });
  for (const number of document.querySelectorAll("[data-count]")) counted.observe(number);
}
