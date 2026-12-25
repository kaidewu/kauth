/** Repeatable value noise, so every visit flies over the same ground. */
const hash = (x: number, z: number) => {
  const s = Math.sin(x * 127.1 + z * 311.7) * 43758.5453;
  return s - Math.floor(s);
};
const smooth = (t: number) => t * t * (3 - 2 * t);

function noise(x: number, z: number): number {
  const [xi, zi] = [Math.floor(x), Math.floor(z)];
  const [u, v] = [smooth(x - xi), smooth(z - zi)];
  const near = hash(xi, zi) * (1 - u) + hash(xi + 1, zi) * u;
  const far = hash(xi, zi + 1) * (1 - u) + hash(xi + 1, zi + 1) * u;
  return near * (1 - v) + far * v;
}

/** A flat valley down the middle, peaks to both sides. */
export function terrainHeight(x: number, z: number): number {
  const ridge = noise(x * 0.33, z * 0.33) * 5.4 + noise(x * 0.9, z * 0.9) * 1.5;
  return Math.min(1, Math.abs(x) / 9) ** 1.4 * ridge + noise(x, z) * 0.22;
}
