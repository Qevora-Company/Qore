// The Qore logo as a machine. Scrolling takes it apart, one part per
// compiler stage, and puts it back together.
import {
  ACESFilmicToneMapping, BoxGeometry, Color, DirectionalLight, ExtrudeGeometry, Group, Mesh, MeshBasicMaterial,
  MeshStandardMaterial, PCFSoftShadowMap, PerspectiveCamera, PlaneGeometry, PMREMGenerator, Scene, ShadowMaterial, Shape,
  Vector2, WebGLRenderer,
} from "three";
import { RoomEnvironment } from "three/examples/jsm/environments/RoomEnvironment.js";
import { OUTER, RING, HEART, BLADE } from "./shapes.js";

const stage = document.querySelector(".machine");
const steps = [...document.querySelectorAll(".step")];
const still = matchMedia("(prefers-reduced-motion:reduce)");
const at = (x, y) => new Vector2((x - 768) / 300, (590 - y) / 300);
const INK = new Color("#14161b"), PALE = new Color("#c3c8d0"), RED = new Color("#f0182f"), PINK = new Color("#f3b9c0");

let renderer;
try {
  renderer = new WebGLRenderer({ antialias: true, alpha: true, powerPreference: "high-performance" });
} catch {
  // The drawn logo stays.
}
if (renderer) start();

function start() {
  const canvas = renderer.domElement;
  renderer.toneMapping = ACESFilmicToneMapping;
  renderer.toneMappingExposure = 1.15;
  renderer.shadowMap.enabled = true;
  renderer.shadowMap.type = PCFSoftShadowMap;

  const scene = new Scene();
  const pmrem = new PMREMGenerator(renderer);
  scene.environment = pmrem.fromScene(new RoomEnvironment(), 0.03).texture;
  scene.environmentIntensity = 0.75;
  const camera = new PerspectiveCamera(26, 1, 1, 60);
  camera.position.z = 13;

  const sun = new DirectionalLight("#fff", 3.2);
  sun.position.set(-4, 6, 9);
  sun.castShadow = true;
  sun.shadow.mapSize.setScalar(innerWidth > 820 ? 2048 : 1024);
  sun.shadow.radius = 7;
  Object.assign(sun.shadow.camera, { left: -7, right: 7, top: 6, bottom: -6, near: 1, far: 26 });
  scene.add(sun, sun.target);
  const wall = new Mesh(new PlaneGeometry(60, 40), new ShadowMaterial({ opacity: 0.2 }));
  wall.position.z = -2.4;
  wall.receiveShadow = true;
  scene.add(wall);

  const q = new Group();
  scene.add(q);
  function part(polygons, depth, color, faded) {
    const group = new Group();
    const material = new MeshStandardMaterial({ color, metalness: 0.55, roughness: 0.34 });
    const pieces = polygons.map((text) => {
      const points = text.split(" ").map((p) => at(...p.split(",").map(Number)));
      const geometry = new ExtrudeGeometry(new Shape(points), {
        depth, bevelEnabled: true, bevelThickness: 0.03, bevelSize: 0.018, bevelOffset: -0.018, bevelSegments: 2,
      });
      geometry.translate(0, 0, -depth / 2);
      geometry.computeBoundingSphere();
      const mesh = new Mesh(geometry, material);
      mesh.castShadow = mesh.receiveShadow = true;
      const middle = geometry.boundingSphere.center;
      mesh.userData.away = new Vector2(middle.x, middle.y).normalize();
      group.add(mesh);
      return mesh;
    });
    q.add(group);
    return { group, material, pieces, color, faded, lift: 0, shown: 1 };
  }
  const parts = [part(OUTER, 0.5, INK, PALE), part(RING, 0.34, INK, PALE), part(HEART, 0.62, INK, PALE), part(BLADE, 0.46, RED, PINK)];
  // How far each part moves towards the viewer when the machine opens.
  const open = [-0.9, 0.2, 1.3, 2.3];

  // Signals that run around the channel between the two rings.
  const track = [[643, 289], [889, 289], [1066, 466], [1066, 712], [768, 890], [647, 890], [470, 713], [470, 466]].map((p) => at(...p));
  const lengths = track.map((p, i) => p.distanceTo(track[(i + 1) % track.length]));
  const total = lengths.reduce((a, b) => a + b);
  const glow = new MeshBasicMaterial({ color: "#ff2b45", toneMapped: false });
  const signals = Array.from({ length: 21 }, (_, i) => {
    const bar = new Mesh(new BoxGeometry(0.12, 0.028, 0.05), glow);
    bar.userData.at = (Math.floor(i / 7) / 3) * total - (i % 7) * 0.1;
    bar.scale.setScalar(1 - (i % 7) * 0.11);
    parts[0].group.add(bar);
    return bar;
  });
  function place(bar, travelled) {
    let d = (((bar.userData.at + travelled) % total) + total) % total, i = 0;
    while (d > lengths[i]) d -= lengths[i++];
    const a = track[i], b = track[(i + 1) % track.length];
    bar.position.set(a.x + ((b.x - a.x) * d) / lengths[i], a.y + ((b.y - a.y) * d) / lengths[i], 0.12);
    bar.rotation.z = Math.atan2(b.y - a.y, b.x - a.x);
  }

  let width = 0, height = 0, spin = 0, spun = 0, travelled = 0, visible = true, frame = 0, last = 0, born = 0;
  const pointer = new Vector2();
  const pose = { x: 0, y: 0, scale: 1, turn: -0.42, tilt: 0.2, open: 0 };

  function resize() {
    width = stage.clientWidth;
    height = stage.clientHeight;
    renderer.setPixelRatio(Math.min(devicePixelRatio, 2));
    renderer.setSize(width, height, false);
    camera.aspect = width / height;
    camera.updateProjectionMatrix();
    draw(performance.now(), true);
  }

  /** Which step is being read: -1 above the first one. */
  function reading() {
    let index = -1;
    steps.forEach((s, i) => { if (s.getBoundingClientRect().top < height * 0.62) index = i; });
    return index;
  }

  function draw(now, jump) {
    const dt = Math.min((now - last) / 1000, 0.05);
    last = now;
    const calm = still.matches;
    const ease = jump || calm ? 1 : 1 - Math.exp(-dt * 5);
    const step = reading();
    const apart = step >= 0 && step < 3;
    const h = 2 * Math.tan((camera.fov * Math.PI) / 360) * camera.position.z, w = h * camera.aspect;
    const wide = width > 820;
    const size = wide ? Math.min(h * 0.86, w * 0.5) : Math.min(w * 0.8, h * (step < 0 ? 0.38 : 0.42));
    const goal = {
      x: wide ? w * (step < 0 ? 0.22 : 0.2) : 0,
      y: wide ? 0 : h * (step < 0 ? 0.26 : 0.24),
      scale: (size / 2.75) * (apart ? 0.74 : 1),
      turn: apart ? -0.78 : -0.42,
      tilt: apart ? 0.36 : 0.2,
      open: apart ? 1 : 0,
    };
    for (const key in goal) pose[key] += (goal[key] - pose[key]) * ease;

    const t = calm ? 0 : now / 1000;
    q.position.set(pose.x, pose.y, 0);
    q.scale.setScalar(pose.scale);
    q.rotation.set(pose.tilt + Math.sin(t * 0.6) * 0.05 + pointer.y * 0.16, pose.turn + Math.sin(t * 0.45) * 0.1 + pointer.x * 0.3, 0);

    if (!born) born = now;
    const age = calm ? 9 : (now - born) / 1000;
    parts.forEach((p, i) => {
      const chosen = step < 0 || step >= 3 || step === i;
      p.shown += ((chosen ? 1 : 0) - p.shown) * ease;
      p.material.color.copy(p.faded).lerp(p.color, p.shown);
      p.lift += ((apart && chosen ? 0.25 : 0) - p.lift) * ease;
      p.group.position.z = open[i] * pose.open + p.lift;
      p.pieces.forEach((mesh, n) => {
        // Pieces fly in when the page opens.
        const k = Math.min(Math.max((age - 0.08 * (i * 2 + n)) / 0.9, 0), 1), far = (1 - k) ** 4;
        mesh.position.set(mesh.userData.away.x * far * 3, mesh.userData.away.y * far * 3, far * (3 + i));
      });
    });
    spin += (spun - spin) * (jump || calm ? 1 : 1 - Math.exp(-dt * 4));
    parts[2].group.rotation.z = -spin * (Math.PI / 2);
    travelled += calm ? 0 : dt * (1.1 + Math.abs(spun - spin) * 5);
    for (const bar of signals) {
      place(bar, travelled);
      bar.visible = age > 1.2;
    }
    renderer.render(scene, camera);
  }

  function loop(now) {
    frame = 0;
    draw(now, false);
    if (visible && !document.hidden && !still.matches) frame = requestAnimationFrame(loop);
  }
  const wake = () => { if (!frame && visible && !document.hidden) { last = performance.now(); frame = requestAnimationFrame(loop); } };

  new ResizeObserver(resize).observe(stage);
  new IntersectionObserver(([e]) => { visible = e.isIntersecting; wake(); }).observe(stage);
  document.addEventListener("visibilitychange", wake);
  still.addEventListener("change", wake);
  addEventListener("scroll", () => { if (still.matches) wake(); }, { passive: true });
  if (matchMedia("(hover:hover)").matches) {
    addEventListener("pointermove", (e) => { if (!still.matches) pointer.set(e.clientX / innerWidth - 0.5, e.clientY / innerHeight - 0.5); }, { passive: true });
  }
  document.querySelector(".story").addEventListener("click", (e) => { if (!e.target.closest("a,button,pre")) { spun += 1; wake(); } });
  setInterval(() => { if (visible && !document.hidden && !still.matches) spun += 1; }, 3600);

  stage.append(canvas);
  resize();
  stage.classList.add("live");
  wake();
}
