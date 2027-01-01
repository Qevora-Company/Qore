// The logo of Qore in pieces, and what happens with them when Studio opens.
const WHITE = ["M605 203h230l-78 77H643L461 462v255l182 182h130l78-78 40 39-116 117H605l-52-53 5-26-21-21-26 26-22-22 26-26-23-23-26 26-22-22 26-26-34 2-52-52v-97l27-23V530l-27-23v-85l52-52 34 6-13-12 22-22 26 26 23-23-26-26 22-22 26 26 21-21-5-27z", "M861 203h70l52 52-5 28 95 93 26-6 53 52v85l-27 23v107l27 23v97l-55 55-59-59 37-36V462L893 280H783z", "M650 298h236l75 76-47 46-56-56H678l-56 56-47-46z", "M553 396l47 46-55 55v186l55 54-47 46-74-74V470z", "M983 396l74 74v239l-32 32-47-46 13-12V497l-55-55z", "M622 760l56 55h155l-66 66H650l-75-75z", "M768 474l115 115-115 115-115-115z", "M903 873l66 65-38 39H801z"];
const RED = ["M878 633l267 268h-75l-72-72 12-9-32-31-11 10-127-128z", "M829 682l127 128-11 11 32 32 11-10 73 72h99l61 62h-174L791 720z"];
// Where each piece goes when the logo comes apart, in its own units.
const AWAY = [[-300, 40], [300, -210], [0, -200], [-230, 0], [240, 30], [-90, 220], [0, 0], [90, 290], [430, 390], [390, 440]];
const still = matchMedia("(prefers-reduced-motion: reduce)").matches;

export function logo(name) {
  const box = document.createElement("template");
  box.innerHTML = `<svg class="${name}" viewBox="374 193 857 794" aria-hidden="true">${[...WHITE.map((d) => `<path class="w" d="${d}"/>`), ...RED.map((d) => `<path class="r" d="${d}"/>`)].join("")}</svg>`;
  return box.content.firstChild;
}

/** The pieces give way a little to the pointer. */
export function alive(mark, area) {
  if (still) return mark;
  const pieces = [...mark.children];
  const place = (x, y) => pieces.forEach((p, i) => { const deep = i === 6 ? 26 : i > 7 ? 38 : 8 + i * 2; p.style.transform = `translate(${x * deep}px,${y * deep}px)`; });
  area.addEventListener("pointermove", (e) => place(e.clientX / innerWidth * 2 - 1, e.clientY / innerHeight * 2 - 1));
  area.addEventListener("pointerleave", () => place(0, 0));
  return mark;
}

/** Starts with the logo where the window showed it, and ends with it in `target()`. */
export async function welcome(version, target) {
  const screen = document.getElementById("welcome");
  if (still) return screen.remove();
  const mark = screen.querySelector(".mark"), words = screen.querySelector("b"), small = screen.querySelector("small"), ring = screen.querySelector(".ring");
  small.textContent = version ? `Qore ${version}` : "";
  const pieces = [...mark.children], all = [];
  const move = (node, frames, options) => { const a = node.animate(frames, { fill: "both", ...options }); all.push(a); return a.finished.catch(() => {}); };
  let over = false;
  const skip = () => { if (over) return; over = true; all.forEach((a) => a.finish()); };
  addEventListener("pointerdown", skip, { once: true });
  addEventListener("keydown", skip, { once: true });
  const part = (fn) => (over ? null : fn());
  move(screen.querySelector(".tile"), { opacity: [1, 0] }, { duration: 260 });
  move(mark, [{ transform: "scale(1)" }, { transform: "scale(1.7)" }], { duration: 960, easing: "cubic-bezier(.3,0,.1,1)" });
  await Promise.all(pieces.map((p, i) => move(p, [
    { transform: "none", easing: "cubic-bezier(.1,.8,.2,1)" },
    { transform: `translate(${AWAY[i][0]}px,${AWAY[i][1]}px) rotate(${i === 6 ? 90 : 0}deg)`, offset: 0.5, easing: "cubic-bezier(.75,0,.1,1)" },
    { transform: i === 6 ? "rotate(180deg)" : "none" }], { duration: i > 7 ? 1080 : 960 })));
  part(() => {
    move(ring, [{ transform: "scale(.5)", opacity: 0.9 }, { transform: "scale(2.6)", opacity: 0 }], { duration: 620, easing: "cubic-bezier(.1,.6,.3,1)" });
    move(mark, [{ transform: "scale(1.7)" }, { transform: "scale(1.78)" }, { transform: "scale(1.7)" }], { duration: 300, easing: "ease-out" });
    move(small, { opacity: [0, 1] }, { duration: 300, delay: 320 });
  });
  await part(() => Promise.all([...words.children].map((c, i) => move(c, [{ transform: "translateY(110%)" }, { transform: "none" }], { duration: 420, delay: i * 28, easing: "cubic-bezier(.15,.9,.25,1)" }))));
  await part(() => new Promise((r) => setTimeout(r, 260)));
  const to = target()?.getBoundingClientRect(), from = mark.getBoundingClientRect();
  if (to?.width && !over) {
    target().style.visibility = "hidden";
    [words, small].forEach((w) => move(w, { opacity: [1, 0] }, { duration: 160 }));
    screen.classList.add("leaving");
    const x = to.left + to.width / 2 - from.left - from.width / 2, y = to.top + to.height / 2 - from.top - from.height / 2;
    await move(mark, [{ transform: "scale(1.7)" }, { transform: `translate(${x}px,${y}px) scale(${1.7 * to.width / from.width})` }], { duration: 480, easing: "cubic-bezier(.5,0,.1,1)" });
    target().style.visibility = "";
  }
  screen.remove();
}
