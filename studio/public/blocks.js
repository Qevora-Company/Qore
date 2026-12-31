// Ready parts for web pages. `art` draws each one in the panel.
const box = (x, y, w, h, o = 0.35) => `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="2" fill="currentColor" opacity="${o}"/>`;
const red = (x, y, w, h) => `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="2" fill="var(--red)"/>`;
export default [
  { name: "Opening", art: box(20, 14, 90, 9, 0.8) + box(20, 28, 70, 5) + red(20, 42, 34, 10) + box(140, 12, 60, 42, 0.18), html: `<section style="display:grid;grid-template-columns:repeat(auto-fit,minmax(280px,1fr));gap:40px;align-items:center;padding:72px 0">
  <div>
    <h1 style="font-size:clamp(34px,6vw,60px);line-height:1.05;margin:0">Say what you make</h1>
    <p style="font-size:19px;max-width:46ch">One sentence that tells a visitor why it is good for them.</p>
    <a href="#start" style="display:inline-block;padding:13px 24px;background:#f5243d;color:#fff;text-decoration:none;font-weight:600">Get started</a>
  </div>
  <img src="/picture.jpg" alt="What the picture shows" style="width:100%;aspect-ratio:4/3;object-fit:cover;background:#dde2ea">
</section>` },
  { name: "Three cards", art: [20, 82, 144].map((x) => box(x, 12, 54, 42, 0.18) + box(x + 6, 19, 26, 5, 0.8) + box(x + 6, 30, 40, 4)).join(""), html: `<section style="display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:18px;padding:40px 0">
  <article style="border:1px solid #ccd3df;padding:22px"><h3>Fast</h3><p>What this means for the visitor.</p></article>
  <article style="border:1px solid #ccd3df;padding:22px"><h3>Simple</h3><p>What this means for the visitor.</p></article>
  <article style="border:1px solid #ccd3df;padding:22px"><h3>Yours</h3><p>What this means for the visitor.</p></article>
</section>` },
  { name: "Form", art: box(60, 10, 100, 10, 0.2) + box(60, 25, 100, 16, 0.2) + red(60, 46, 34, 9), html: `<form method="post" action="/contact" style="display:grid;gap:14px;max-width:460px;padding:40px 0">
  <label>Name<br><input name="name" required style="width:100%;padding:10px"></label>
  <label>Message<br><textarea name="message" rows="4" required style="width:100%;padding:10px"></textarea></label>
  <button style="justify-self:start;padding:12px 22px;background:#f5243d;color:#fff;border:0;font-weight:600">Send</button>
</form>` },
  { name: "Prices", art: box(30, 10, 46, 46, 0.18) + red(86, 6, 48, 54) + box(144, 10, 46, 46, 0.18), html: `<section style="display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:18px;padding:40px 0">
  <article style="border:1px solid #ccd3df;padding:24px"><h3>Small</h3><p style="font-size:34px;margin:8px 0"><b>$5</b> a month</p><ul><li>First thing</li><li>Second thing</li></ul></article>
  <article style="border:2px solid #f5243d;padding:24px"><h3>Large</h3><p style="font-size:34px;margin:8px 0"><b>$12</b> a month</p><ul><li>Everything in Small</li><li>Third thing</li></ul></article>
</section>` },
  { name: "Questions", art: [12, 28, 44].map((y) => box(24, y, 172, 11, 0.2) + box(30, y + 3, 80, 4, 0.8)).join(""), html: `<section style="padding:40px 0;max-width:720px">
  <h2>Questions</h2>
  <details style="border-top:1px solid #ccd3df;padding:14px 0"><summary style="font-weight:600;cursor:pointer">How does it work?</summary><p>A short answer.</p></details>
  <details style="border-top:1px solid #ccd3df;padding:14px 0"><summary style="font-weight:600;cursor:pointer">What does it cost?</summary><p>A short answer.</p></details>
</section>` },
  { name: "Footer", art: box(20, 40, 180, 1, 0.5) + box(20, 47, 60, 5) + box(160, 47, 40, 5), html: `<footer style="display:flex;flex-wrap:wrap;gap:12px 28px;justify-content:space-between;border-top:1px solid #ccd3df;padding:24px 0;margin-top:48px">
  <span>© Your name</span>
  <nav style="display:flex;gap:18px"><a href="/">Home</a><a href="/contact">Contact</a></nav>
</footer>` },
];
