/** Repeatable value noise, so every visit flies over the same ground. */
const hash = (x, z) => {
  const s = Math.sin(x * 127.1 + z * 311.7) * 43758.5453;
  return s - Math.floor(s);
};
const smooth = (t) => t * t * (3 - 2 * t);

function noise(x, z) {
  const [xi, zi] = [Math.floor(x), Math.floor(z)];
  const [u, v] = [smooth(x - xi), smooth(z - zi)];
  const near = hash(xi, zi) * (1 - u) + hash(xi + 1, zi) * u;
  const far = hash(xi, zi + 1) * (1 - u) + hash(xi + 1, zi + 1) * u;
  return near * (1 - v) + far * v;
}

/** A flat valley down the middle, peaks to both sides. */
function terrainHeight(x, z) {
  const ridge = noise(x * 0.33, z * 0.33) * 5.4 + noise(x * 0.9, z * 0.9) * 1.5;
  return Math.min(1, Math.abs(x) / 9) ** 1.4 * ridge + noise(x, z) * 0.22;
}

const ROWS = 34;
const EDGE = 22;
const shade = new OffscreenCanvas(400, 400);
const glow = shade.getContext("2d");
let canvas, ctx, view;
let color = "";
let travel = 0;
let last = 0;
let frame = 0;

/** The planet's soft disc. Canvas fades to grey, so the colour is masked instead. */
function paintGlow() {
  glow.globalCompositeOperation = "source-over";
  glow.fillStyle = color;
  glow.fillRect(0, 0, 400, 400);
  glow.globalCompositeOperation = "destination-in";
  const disc = glow.createRadialGradient(120, 90, 0, 200, 200, 200);
  disc.addColorStop(0, "#000");
  disc.addColorStop(1, "transparent");
  glow.fillStyle = disc;
  glow.fillRect(0, 0, 400, 400);
}

function trace(points) {
  ctx.beginPath();
  points.forEach(([x, y], n) => (n ? ctx.lineTo(x, y) : ctx.moveTo(x, y)));
}

function draw(now) {
  const { width: w, height: h, scale: dpr } = view;
  const [pw, ph] = [Math.round(w * dpr), Math.round(h * dpr)];
  if (canvas.width !== pw || canvas.height !== ph) {
    canvas.width = pw;
    canvas.height = ph;
  }
  const lost = view.state === "cancelled";
  const working = view.state === "working";
  const moving = !view.reducedMotion && !lost;
  if (moving) travel += (Math.min(50, now - last) / 1000) * (working ? 3.6 : 0.45);
  last = now;

  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const wide = w > 830;
  const cx = w * (wide ? 0.7 : 0.5);
  const horizon = h * (wide ? 0.4 : 0.15);
  const focal = h * (wide ? 0.98 : 0.52);
  const eye = wide ? 3.6 : 3.1;
  const at = (x, y, z) => [cx + (x / z) * focal, horizon + ((eye - y) / z) * focal * 0.8];

  const radius = h * (wide ? 0.36 : 0.17);
  const [px, py] = [cx + (wide ? w * 0.06 : 0), horizon + radius * 0.12];
  ctx.strokeStyle = color;
  ctx.globalAlpha = lost ? 0.1 : 0.34;
  ctx.drawImage(shade, px - radius, py - radius, radius * 2, radius * 2);
  ctx.globalAlpha = lost ? 0.18 : 0.7;
  ctx.lineWidth = 1.25;
  ctx.beginPath();
  ctx.arc(px, py, radius, 0, 7);
  ctx.stroke();

  // Far to near: each ridge erases what it hides before it is drawn.
  ctx.lineWidth = 1;
  ctx.lineJoin = "round";
  const start = Math.floor(travel);
  for (let i = ROWS; i >= 2; i--) {
    const z = i - (travel - start);
    if (z < 1.6) continue;
    const row = start + i;
    const ridge = [];
    for (let x = -EDGE; x <= EDGE; x += 0.5) ridge.push(at(x, terrainHeight(x, row), z));
    trace(ridge);
    ctx.lineTo(w * 2, h * 2);
    ctx.lineTo(-w, h * 2);
    ctx.closePath();
    ctx.globalCompositeOperation = "destination-out";
    ctx.globalAlpha = 1;
    ctx.fill();
    ctx.globalCompositeOperation = "source-over";
    ctx.globalAlpha = (lost ? 0.35 : 1) * Math.max(0.1, 0.62 - z / 56);
    trace(ridge);
    for (let n = 0; n < ridge.length && i < ROWS; n += 2) {
      const x = -EDGE + n * 0.5;
      ctx.moveTo(...ridge[n]);
      ctx.lineTo(...at(x, terrainHeight(x, row + 1), z + 1));
    }
    ctx.stroke();
  }

  // Guidance gates open while the passkey is checked.
  if (working) {
    ctx.lineWidth = 1.4;
    for (let gate = 7; gate >= 1; gate--) {
      const z = gate * 3.6 - ((travel * 1.2) % 3.6);
      if (z < 3) continue;
      const [left, top] = at(-1.5, 3.7, z);
      const [right, bottom] = at(1.5, 1.2, z);
      ctx.globalAlpha = Math.min(1, 4.5 / z + 0.25);
      ctx.strokeRect(left, top, right - left, bottom - top);
    }
  }

  // The form's side of the page stays empty.
  const [from, to] = wide ? [0.36, 0.52] : [0.5, 0.36];
  const fade = wide
    ? ctx.createLinearGradient(w * from, 0, w * to, 0)
    : ctx.createLinearGradient(0, h * from, 0, h * to);
  fade.addColorStop(0, "transparent");
  fade.addColorStop(1, "#000");
  ctx.globalAlpha = 1;
  ctx.globalCompositeOperation = "destination-in";
  ctx.fillStyle = fade;
  ctx.fillRect(0, 0, w, h);
  ctx.globalCompositeOperation = "source-over";
  if (moving) frame = requestAnimationFrame(draw);
}

addEventListener("message", ({ data }) => {
  if (data.canvas) {
    canvas = data.canvas;
    ctx = canvas.getContext("2d");
  }
  view = data;
  color = data.tokens.accent;
  cancelAnimationFrame(frame);
  paintGlow();
  last = performance.now();
  frame = requestAnimationFrame(draw);
});
