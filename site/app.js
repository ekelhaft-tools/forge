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
