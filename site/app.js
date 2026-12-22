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

// The demo session. Without script every step is listed beside the full log.
// Here it becomes a player: one step at a time, the log grows with it, and it
// waits for a click wherever a person decides.
const sim = document.querySelector("#sim");
{
  const steps = [...sim.querySelectorAll(".sim-steps > li")];
  const rows = [...sim.querySelectorAll("[data-step]")];
  const list = sim.querySelector(".sim-steps");
  const button = (name, text, act) => {
    const el = document.createElement("button");
    el.type = "button";
    el.className = name;
    el.textContent = text;
    el.addEventListener("click", act);
    return el;
  };
  let at = 0;
  let playing = MOTION;
  let visible = false;
  let timer;

  const rail = document.createElement("ol");
  rail.className = "sim-rail";
  rail.setAttribute("aria-label", "Steps of the session");
  const marks = steps.map((step, index) => {
    const mark = button("", "", () => { playing = false; show(index); });
    const label = document.createElement("span");
    label.textContent = step.dataset.name;
    mark.append(label);
    mark.setAttribute("aria-label", step.dataset.name);
    const item = document.createElement("li");
    item.append(mark);
    rail.append(item);
    return mark;
  });
  const back = button("sim-back", "Back", () => { playing = false; show(at - 1); });
  const toggle = button("sim-play", "Play", () => {
    playing = !playing;
    if (playing && "end" in steps[at].dataset) show(0);
    else { settle(); wait(1200); }
  });
  const next = button("sim-next", "Next", () => {
    const again = "end" in steps[at].dataset;
    if (again) playing = MOTION;
    show(again ? 0 : at + 1);
  });
  const controls = document.createElement("div");
  controls.className = "sim-controls";
  controls.append(back, toggle, next);

  // Lines come in at reading pace. Pausing shows the rest of the step at once.
  const settle = () => { if (!playing) steps[at].classList.remove("run"); };
  const wait = (time) => {
    clearTimeout(timer);
    const { gate, end } = steps[at].dataset;
    if (end !== undefined) playing = false;
    toggle.textContent = playing ? "Pause" : "Play";
    list.setAttribute("aria-live", playing ? "off" : "polite");
    if (playing && visible && !gate) timer = setTimeout(() => show(at + 1), time);
  };
  const show = (index) => {
    at = Math.max(0, Math.min(index, steps.length - 1));
    const step = steps[at];
    let time = 0;
    for (const line of step.querySelectorAll(".talk li, .sim-why, .sim-gate")) {
      line.style.setProperty("--d", `${time}ms`);
      time += 500 + line.textContent.length * 14;
    }
    steps.forEach((other, i) => {
      other.classList.toggle("on", i === at);
      other.classList.toggle("run", i === at && playing);
      marks[i].classList.toggle("past", i < at);
      marks[i].toggleAttribute("aria-current", i === at);
      if (i === at) marks[i].setAttribute("aria-current", "step");
    });
    const fresh = rows.filter((row) => Number(row.dataset.step) === at);
    for (const row of rows) {
      const order = playing ? fresh.filter((other) => other.tagName === row.tagName).indexOf(row) : -1;
      row.style.setProperty("--d", `${Math.max(0, order) * 450}ms`);
      row.classList.toggle("later", Number(row.dataset.step) > at);
      row.classList.toggle("fresh", Number(row.dataset.step) === at);
    }
    const { gate, end } = step.dataset;
    back.disabled = at === 0;
    next.textContent = gate ?? (end === undefined ? "Next" : "Play again");
    next.classList.toggle("gate", Boolean(gate));
    wait(time + 2200);
  };

  sim.querySelector(".sim-body").before(rail);
  list.after(controls);
  sim.classList.add("live");
  show(0);
  if (MOTION) {
    new IntersectionObserver(([entry]) => {
      if (entry.isIntersecting === visible) return;
      visible = entry.isIntersecting;
      if (visible && playing) show(at);
      else clearTimeout(timer);
    }, { threshold: 0.3 }).observe(sim);
  } else {
    visible = true;
  }
}

// Terminals replay their example as if typed when they come into view.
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
  const seen = new IntersectionObserver((entries) => {
    for (const { target, isIntersecting } of entries) {
      if (!isIntersecting) continue;
      seen.unobserve(target);
      play(target.querySelector("pre"));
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
