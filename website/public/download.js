// The download page: the window that comes together, the tour, the before and
// after, and the right files for the computer you are on.
import { $, calm, copied, el } from "/qore.js";

const all = (query, within = document) => [...within.querySelectorAll(query)];
const stage = document.querySelector(".stage");

// ---- What moves with the page ----
const articles = all(".tale article");
let shown = "start", asked = false;
function follow() {
  asked = false;
  if (!calm.matches) {
    const room = $("launch").offsetHeight - stage.offsetHeight;
    // It is whole a little before the page moves on, so that it can be looked at.
    const p = Math.min(1, Math.max(0, scrollY / (room * 0.8))), eased = p * p * (3 - 2 * p);
    stage.style.setProperty("--p", eased.toFixed(4));
    stage.classList.toggle("past", eased > 0.3);
  }
  let now = articles[0];
  for (const a of articles) if (a.getBoundingClientRect().top < innerHeight * 0.5) now = a;
  if (now.dataset.step !== shown) {
    const before = document.querySelector(".pile .on");
    all(".pile img").forEach((img) => { img.style.zIndex = img === before ? 0 : -1; img.classList.toggle("on", img.dataset.show === now.dataset.step); });
    document.querySelector(".pile .on").style.zIndex = 1;
    shown = now.dataset.step;
  }
}
const ask = () => { if (!asked) { asked = true; requestAnimationFrame(follow); } };
addEventListener("scroll", ask, { passive: true });
addEventListener("resize", ask);
follow();

// ---- Before and after ----
$("slide").addEventListener("input", (e) => $("versus").style.setProperty("--at", e.target.value + "%"));

// ---- Colors ----
for (const b of all("[data-look]")) {
  b.addEventListener("click", () => {
    const name = b.dataset.look;
    for (const other of all("[data-look]")) other.setAttribute("aria-pressed", other === b);
    const img = el("img");
    Object.assign(img, { width: 2000, height: 1176, alt: `Qore Studio in the ${b.textContent} colors`, src: `/shots/${name}.webp` });
    $("look").dataset.open = name;
    img.decode().then(() => {
      if ($("look").dataset.open !== name) return;
      $("look").append(img);
      const old = all("img", $("look")).slice(0, -1);
      setTimeout(() => old.forEach((o) => o.remove()), calm.matches ? 0 : 650);
    }, () => {});
  });
}

// ---- A screenshot, large ----
const large = $("large"), picture = large.querySelector("img");
for (const b of all("[data-open]")) {
  b.addEventListener("click", () => {
    const img = b.querySelector("img:last-of-type");
    Object.assign(picture, { src: `/shots/${b.dataset.open}.webp`, alt: img.alt, width: img.width, height: img.height });
    picture.setAttribute("width", img.getAttribute("width"));
    picture.setAttribute("height", img.getAttribute("height"));
    large.showModal();
    // On a phone it is wider than the screen: begin at the part that was shown.
    picture.parentNode.scrollLeft = (parseFloat(getComputedStyle(b).getPropertyValue("--x")) || 0) / 100 * picture.offsetWidth;
  });
}
$("shut").addEventListener("click", () => large.close());
large.addEventListener("click", (e) => { if (e.target !== picture) large.close(); });

// ---- Your computer ----
function system(name) {
  for (const b of all("[data-pick]")) b.setAttribute("aria-pressed", b.dataset.pick === name);
  for (const part of all("[data-os]")) part.hidden = part.dataset.os !== name;
}
for (const b of all("[data-pick]")) b.addEventListener("click", () => system(b.dataset.pick));
const agent = navigator.userAgent;
const phone = /Android|iPhone|iPad|Mobile/.test(agent) || (/Mac/.test(agent) && navigator.maxTouchPoints > 1);
const yours = phone || /Windows/.test(agent) ? "windows" : /Mac/.test(agent) ? "mac" : /Linux|X11/.test(agent) ? "linux" : "windows";
system(yours);
const get = $("get");
if (phone) {
  get.href = "#files"; get.textContent = "See the downloads";
  $("others").remove();
  $("about").textContent = "Version 1.0.1, free and open source. It runs on a computer with Windows, macOS or Linux, not on a phone.";
} else if (yours === "mac") {
  get.href = "#files"; get.textContent = "Download for Mac";
  $("others").textContent = "Windows and Linux";
  $("about").textContent = "Version 1.0.1, 7 MB. Free and open source, for Apple and Intel chips.";
} else if (yours === "linux") {
  get.href = document.querySelector('[data-os="linux"] .wide').href; get.textContent = "Download for Linux";
  $("others").textContent = "Windows and Mac";
  $("about").textContent = "Version 1.0.1, 8 MB. Free and open source, for Ubuntu 24.04, Debian 13 or something as new.";
}
// The file is on its way; now show what to do with it.
get.addEventListener("click", () => { if (get.hash !== "#files") setTimeout(() => $("files").scrollIntoView(), 600); });

for (const b of all("[data-chip]")) {
  b.addEventListener("click", () => {
    for (const other of all("[data-chip]")) other.setAttribute("aria-pressed", other === b);
    $("chip").textContent = b.dataset.chip;
  });
}
for (const tape of all(".tape")) tape.querySelector("button").addEventListener("click", (e) => copied(e.target, all(".cmd1", tape).map((c) => c.textContent).join("\n")));
