const ember = {
  blend: "lighter",
  gradient: ["#ff530b", "#ffa039", "#ffe0a6", "#ff932d", "#ff5009"],
  left: "#ff8619",
  right: "#ff8841",
  c1: "255,94,8",
  c2: "255,66,8",
  hot: "#fff9e9",
  shade: ["#30180a", "#3c1c09", "#522608", "#36140600"],
};
const silver = {
  blend: "multiply",
  gradient: ["#ec4627", "#ff754a", "#fa4924", "#f23013", "#d13313"],
  left: "#ee5134",
  right: "#fa6441",
  c1: "245,132,98",
  c2: "255,124,92",
  hot: "#c31908",
  shade: ["#fff9f7", "#ffebe5", "#ffcdb9", "#fe967900"],
};
let p;
// Project a rippling sphere and its filaments once at display resolution.
// Only the traveling lights need repainting as the scene breathes.
const TAU = Math.PI * 2;
const { sin, cos, exp, sqrt, abs, min, max } = Math;
function randomSource() {
  let seed = 587;
  return () => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed / 4294967296;
  };
}
function glow(ctx, x, y, r, color, alpha) {
  const g = ctx.createRadialGradient(x, y, 0, x, y, r);
  for (const [at, k] of [
    [0, 1],
    [0.18, 0.63],
    [0.48, 0.23],
    [0.78, 0.045],
    [1, 0],
  ])
    g.addColorStop(at, `rgba(${color},${alpha * k})`);
  ctx.fillStyle = g;
  ctx.fillRect(x - r, y - r, 2 * r, 2 * r);
}
function gradient(c, r) {
  const g = c.createLinearGradient(-r, -r * 0.34, r, r * 0.34);
  p.gradient.forEach((color, i) => g.addColorStop(i / 4, color));
  return g;
}
function orbit(t, rx, ry, angle) {
  const x = rx * cos(t),
    y = ry * sin(t);
  return [x * cos(angle) - y * sin(angle), x * sin(angle) + y * cos(angle)];
}
function wave(x, i) {
  const spread = i - 0.5;
  return (
    14 -
    13 * sin(x * 0.014) +
    (24 + 12 * cos(x * 0.018)) * sin(x * 0.016 + 0.1 + i * 0.84) +
    46 * spread * cos(x * 0.012 - 0.9 + i * 0.42) +
    7 * sin(6 * i + x * 0.026)
  );
}
function field(ctx, w, h) {
  const rnd = randomSource();
  ctx.globalCompositeOperation = p.blend;
  for (let n = 0; n < 6 * w; n++) {
    const x = (rnd() - 0.5) * w,
      y = (rnd() + rnd() + rnd() - 1.5) * h * 0.42;
    const size = 0.24 + rnd() ** 4 * 1.32;
    const fade = (1 - ((2 * x) / w) ** 2) * max(0, 1 - ((2 * y) / h) ** 2);
    ctx.fillStyle = x < 0 ? p.left : p.right;
    ctx.globalAlpha = rnd() ** 3 * 0.75 * fade;
    ctx.fillRect(x, y, size, size);
  }
  const color = gradient(ctx, 245);
  ctx.fillStyle = ctx.strokeStyle = color;
  const edge = w / 2;
  for (let strand = 0; strand <= 68; strand++) {
    const u = strand / 68;
    ctx.globalAlpha = 0.042 + 0.03 * sin(u * 12);
    ctx.lineWidth = 0.58;
    ctx.beginPath();
    for (let x = -edge; x < edge; x += 2) ctx.lineTo(x, wave(x, u));
    ctx.stroke();
    for (let x = -edge + rnd() * 5; x < edge; x += 3 + rnd() * 2.7) {
      const y = wave(x, u);
      const s = 0.38 + 0.91 * rnd() ** 2;
      ctx.globalAlpha =
        (0.14 + 0.7 * rnd() ** 2) * (0.76 + 0.24 * cos(x * 0.055 + u * 7));
      ctx.fillRect(x, y, s, s);
      if (rnd() < 0.4) {
        ctx.globalAlpha *= 0.6;
        ctx.fillRect(x, y + (rnd() - 0.5) * 85 * rnd() ** 2, s, s);
      }
    }
  }
  ctx.globalAlpha = 1;
  glow(ctx, -115, 18, 168, p.c1, 0.12);
  glow(ctx, 117, -6, 181, p.c2, 0.12);
}
function surface(theta, lat, tilt, twist, scale) {
  const s = sin(lat),
    c = cos(lat);
  const phi = theta + twist * s;
  const a =
    lat +
    0.17 * sin(3 * phi + 4 * lat + 0.8) * c +
    0.115 * cos(2 * phi - lat * 3) * c;
  const rad =
    scale *
    (0.95 +
      0.041 * sin(phi * 3 + lat * 4) * c +
      0.038 * cos(phi * 4 - lat * 3) * c);
  const x = rad * cos(a) * cos(phi),
    y = rad * sin(a),
    z = rad * cos(a) * sin(phi);
  const k = 1 + (0.08 * z) / 100;
  return [
    k * (x * cos(tilt) - y * sin(tilt)),
    k * (y * cos(tilt) + x * sin(tilt)),
    z,
  ];
}
function sphere(c) {
  const rnd = randomSource();
  const color = gradient(c, 89);
  c.globalCompositeOperation = p.blend;
  glow(c, -56, -20, 163, p.c1, 0.3);
  glow(c, 55, 24, 147, p.c2, 0.27);
  c.globalCompositeOperation = "source-over";
  const shade = c.createRadialGradient(0, 0, 0, 0, 0, 99);
  shade.addColorStop(0, p.shade[0]);
  shade.addColorStop(0.55, p.shade[1]);
  shade.addColorStop(0.82, p.shade[2]);
  shade.addColorStop(1, p.shade[3]);
  c.fillStyle = shade;
  c.fillRect(-100, -100, 200, 200);
  c.globalCompositeOperation = p.blend;
  c.fillStyle = c.strokeStyle = color;
  for (let i = 0; i < 4; i++) {
    c.beginPath();
    c.ellipse(0, 0, 106 + i * 6, 106 + i * 6, 0, 0, TAU);
    c.setLineDash(i === 1 ? [1, 4] : []);
    c.lineWidth = i === 1 ? 1 : 0.5;
    c.globalAlpha = [0.29, 0.45, 0.07, 0.12][i];
    c.stroke();
  }
  c.setLineDash([]);
  for (let n = 0; n < 10800; n++) {
    const d = 100 * sqrt(1 - rnd() ** 2) * (0.81 + rnd() * 0.23),
      t = TAU * rnd();
    c.globalAlpha = rnd() ** 2 * 0.67;
    const s = 0.3 + 0.84 * rnd();
    c.fillRect(cos(t) * d, sin(t) * d, s, s);
  }
  for (const [tilt, twist, layers, weight] of [
    [0.68, 1.3, 58, 0.47],
    [-0.38, -0.92, 102, 1],
  ]) {
    for (let j = 0; j <= layers; j++) {
      const u = j / layers,
        lat = (u - 0.5) * Math.PI;
      c.beginPath();
      const steps = Math.ceil(max(0.17, cos(lat)) * 290);
      const points = [];
      for (let n = 0; n <= steps; n++) {
        const [x, y, z] = surface((TAU * n) / steps, lat, tilt, twist, 98);
        c.lineTo(x, y);
        points.push([x, y, z]);
      }
      c.lineWidth = 0.46;
      c.globalAlpha = weight * (0.042 + 0.043 * cos(16 * u));
      c.stroke();
      for (const [x, y, z] of points) {
        const s = 0.42 + 0.69 * rnd() ** 2;
        c.globalAlpha = weight * (z < 0 ? 0.13 : 0.5) * (0.6 + rnd() * 0.7);
        c.fillRect(x, y, s, s);
      }
    }
  }
  // Narrow luminous ribbons follow different great circles through the shell.
  for (const [tilt, phase, span, weight] of [
    [-0.46, 0, 24, 1],
    [0.81, 2.6, 14, 0.68],
    [1.8, 1, 11, 0.4],
  ]) {
    for (let j = 0; j < span; j++) {
      const u = j / (span - 1) - 0.5;
      c.beginPath();
      for (let n = 0; n <= 360; n++) {
        const t = (TAU * n) / 360;
        const a =
          0.52 * sin(2 * t + phase) +
          0.23 * sin(t * 3 - 0.4) +
          u * (0.3 + 0.19 * sin(4 * t) + 0.09 * sin(2 * t + phase));
        const r = 91 + 5 * cos(t * 3 + phase) + u * 9;
        const x = r * cos(t) * cos(a),
          y = r * sin(a);
        c.lineTo(x * cos(tilt) - y * sin(tilt), y * cos(tilt) + x * sin(tilt));
      }
      c.lineWidth = 0.56;
      c.globalAlpha = weight * (0.135 + 0.48 * exp(-u * u * 85));
      c.stroke();
    }
  }
  c.globalAlpha = 1;
  glow(c, -59, -55, 32, p.c1, 0.4);
  glow(c, 52, 65, 45, p.c2, 0.5);
  for (let i = 0; i < 6; i++) {
    const t = (TAU * i) / 6 + 0.1;
    const [x, y] = surface(t, 0.12, -0.5, 0.12, 94);
    glow(c, x, y, 13, p.c1, 0.4);
  }
  c.strokeStyle = color;
  c.lineWidth = 0.65;
  for (const [rx, ry, angle, opacity] of paths) {
    c.globalAlpha = opacity;
    c.beginPath();
    c.ellipse(0, 0, rx, ry, angle, 0, TAU);
    c.stroke();
  }
  c.globalAlpha = 1;
}
const paths = [
  [149, 43, -0.32, 0.55],
  [128, 61, 0.48, 0.24],
];
class XiheOrbit extends HTMLElement {
  connectedCallback() {
    const layers = Array.from({ length: 3 }, () =>
      document.createElement("canvas"),
    );
    this.replaceChildren(...layers);
    const motion = matchMedia("(prefers-reduced-motion: reduce)");
    const redraw = () => {
      p = document.documentElement.classList.contains("paper") ? silver : ember;
      const w = this.clientWidth,
        h = this.clientHeight;
      if (!w || !h) {
        cancelAnimationFrame(this.anim);
        return;
      }
      const scale = h / 340;
      const dpi = min(devicePixelRatio, 2);
      const contexts = layers.map((canvas, i) => {
        const width = i === 0 ? w : min(w, h);
        canvas.width = Math.round(width * dpi);
        canvas.height = Math.round(h * dpi);
        canvas.style.width = width + "px";
        const c = canvas.getContext("2d");
        c.setTransform(
          dpi * scale,
          0,
          0,
          dpi * scale,
          canvas.width / 2,
          canvas.height / 2,
        );
        return c;
      });
      field(contexts[0], w / scale, 340);
      sphere(contexts[1]);
      this.setAttribute("rendered", "");
      const ctx = contexts[2];
      ctx.globalCompositeOperation = p.blend;
      let last = -100;
      const frame = (time) => {
        if (time - last >= 50) {
          last = time;
          ctx.clearRect(-170, -170, 340, 340);
          for (let i = 0; i < 5; i++) {
            const [rx, ry, angle] = paths[i % 2];
            const t = i * 2.53 + 0.38 + time * 0.00015 * (i % 2 ? 1 : -1);
            const [x, y] = orbit(t, rx, ry, angle);
            const channel = x < 0 ? p.c1 : p.c2;
            glow(ctx, x, y, 11, channel, 0.82);
            glow(ctx, x, y, 4, channel, 1);
            ctx.fillStyle = p.hot;
            ctx.beginPath();
            ctx.arc(x, y, 1.45, 0, TAU);
            ctx.fill();
          }
        }
        if (!motion.matches && !document.hidden)
          this.anim = requestAnimationFrame(frame);
      };
      cancelAnimationFrame(this.anim);
      frame(0);
    };
    this.resize = new ResizeObserver(redraw);
    this.resize.observe(this);
    this.events = new AbortController();
    const { signal } = this.events;
    document.addEventListener("visibilitychange", redraw, { signal });
    motion.addEventListener("change", redraw, { signal });
    this.theme = new MutationObserver(redraw);
    this.theme.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["class"],
    });
  }
  disconnectedCallback() {
    this.theme.disconnect();
    this.resize.disconnect();
    this.events.abort();
    cancelAnimationFrame(this.anim);
  }
}
customElements.define("xihe-orbit", XiheOrbit);
