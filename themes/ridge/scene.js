let canvas,
  ctx,
  view,
  started = 0,
  frame = 0;

const noise = (n) => {
  const s = Math.sin(n * 127.1) * 43758.5453;
  return s - Math.floor(s);
};

function draw(now) {
  const { width: w, height: h, scale: dpr } = view;
  if (canvas.width !== w * dpr || canvas.height !== h * dpr) {
    canvas.width = w * dpr;
    canvas.height = h * dpr;
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const wide = w > 830;
  const cx = wide ? w * 0.73 : w * 0.62;
  const cy = wide ? h * 0.52 : h * 0.3;
  const gap = wide ? 12.5 : 9;
  const rings = Math.floor((wide ? h * 0.6 : h * 0.33) / gap);
  const age = (now - started) / 1000;
  const waiting = view.state === "working";
  const front = waiting && !view.reducedMotion ? ((age * 0.55) % 1.25) * rings : -9;
  ctx.lineCap = "round";
  for (let i = 1; i <= rings; i++) {
    const lit =
      waiting && view.reducedMotion ? 0.6 : Math.max(0, 1 - Math.abs(i - front) / 4);
    ctx.lineWidth = gap * (0.34 + lit * 0.22);
    ctx.strokeStyle = lit > 0.02 ? view.tokens.accent : view.tokens.line;
    ctx.globalAlpha = view.state === "cancelled" ? 0.22 : 0.42 + lit * 0.58;
    ctx.beginPath();
    let down = false;
    for (let a = 0; a <= 360; a += 2) {
      const t = (a * Math.PI) / 180;
      const broken = noise(i * 31 + Math.floor((a + i * 23) / 19)) < 0.085;
      const warp = 1 + 0.07 * Math.sin(2 * t + i * 0.09) + 0.035 * Math.sin(5 * t - i * 0.21);
      const r = i * gap * warp;
      const x = cx + Math.cos(t) * r * 0.8 + Math.sin(i * 0.16) * 6;
      const y = cy + Math.sin(t) * r * (Math.sin(t) > 0 ? 1.12 : 0.98);
      if (broken) down = false;
      else if (down) ctx.lineTo(x, y);
      else {
        ctx.moveTo(x, y);
        down = true;
      }
    }
    ctx.stroke();
  }
  // The form's side stays empty: it ends at 424px when wide.
  const fade = wide
    ? ctx.createLinearGradient(520, 0, 440, 0)
    : ctx.createLinearGradient(0, h * 0.44, 0, h * 0.56);
  fade.addColorStop(0, "#000");
  fade.addColorStop(1, "transparent");
  ctx.globalAlpha = 1;
  ctx.globalCompositeOperation = "destination-in";
  ctx.fillStyle = fade;
  ctx.fillRect(0, 0, w, h);
  ctx.globalCompositeOperation = "source-over";
  if (waiting && !view.reducedMotion) frame = requestAnimationFrame(draw);
}

addEventListener("message", ({ data }) => {
  if (data.canvas) {
    canvas = data.canvas;
    ctx = canvas.getContext("2d");
  }
  if (view?.state !== data.state) started = performance.now();
  view = data;
  cancelAnimationFrame(frame);
  frame = requestAnimationFrame(draw);
});
