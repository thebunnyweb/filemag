// Copy buttons and the guide's "you are here" marker. No tracking, no requests.
for (const btn of document.querySelectorAll("[data-copy]")) {
  btn.addEventListener("click", async () => {
    const target = document.getElementById(btn.dataset.copy) || btn.closest(".cmd")?.querySelector("code");
    if (!target) return;
    try {
      await navigator.clipboard.writeText(target.textContent.trim());
      btn.textContent = "Copied";
      btn.classList.add("done");
      setTimeout(() => { btn.textContent = "Copy"; btn.classList.remove("done"); }, 1600);
    } catch {
      btn.textContent = "Press ⌘C";
    }
  });
}

// Every multi-line command block in the guide gets its own copy button.
for (const pre of document.querySelectorAll("pre.cmd")) {
  const b = document.createElement("button");
  b.className = "copy";
  b.type = "button";
  b.textContent = "Copy";
  b.dataset.copy = "";
  pre.appendChild(b);
  b.addEventListener("click", async () => {
    await navigator.clipboard.writeText(pre.querySelector("code").textContent.trim());
    b.textContent = "Copied";
    b.classList.add("done");
    setTimeout(() => { b.textContent = "Copy"; b.classList.remove("done"); }, 1600);
  });
}

const links = [...document.querySelectorAll(".toc a")];
if (links.length && "IntersectionObserver" in window) {
  const byId = new Map(links.map((a) => [a.hash.slice(1), a]));
  const seen = new Set();
  const io = new IntersectionObserver((entries) => {
    for (const e of entries) e.isIntersecting ? seen.add(e.target.id) : seen.delete(e.target.id);
    const first = [...byId.keys()].find((id) => seen.has(id));
    if (!first) return;
    links.forEach((a) => a.classList.toggle("on", a === byId.get(first)));
  }, { rootMargin: "-70px 0px -60% 0px" });
  for (const id of byId.keys()) {
    const el = document.getElementById(id);
    if (el) io.observe(el);
  }
}
