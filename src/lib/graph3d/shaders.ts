// Shaders GLSL de l'orbe (création originale : verre sombre irisé, nébuleuse
// intérieure, points lumineux, rubans additifs).

/** Palette cosinus (rose → violet → bleu glacier → menthe) utilisée par le verre et la nébuleuse. */
/** Palette cyclique rose → violet → bleu glacier → cyan → rose (pas de jaune). */
const PALETTE = /* glsl */ `
vec3 orbPalette(float t) {
  t = fract(t) * 4.0;
  vec3 pink = vec3(1.0, 0.36, 0.80);
  vec3 violet = vec3(0.58, 0.38, 1.0);
  vec3 ice = vec3(0.45, 0.62, 1.0);
  vec3 cyan = vec3(0.30, 0.95, 1.0);
  vec3 c = mix(pink, violet, smoothstep(0.0, 1.0, t));
  c = mix(c, ice, smoothstep(1.0, 2.0, t));
  c = mix(c, cyan, smoothstep(2.0, 3.0, t));
  c = mix(c, pink, smoothstep(3.0, 4.0, t));
  // Couleurs choisies en sRGB, rendues en linéaire (l'OutputPass reconvertit).
  return pow(c, vec3(2.2));
}
`;

const NOISE = /* glsl */ `
float hash3(vec3 p) {
  p = fract(p * 0.3183099 + 0.1);
  p *= 17.0;
  return fract(p.x * p.y * p.z * (p.x + p.y + p.z));
}
float vnoise(vec3 x) {
  vec3 i = floor(x);
  vec3 f = fract(x);
  f = f * f * (3.0 - 2.0 * f);
  return mix(mix(mix(hash3(i + vec3(0, 0, 0)), hash3(i + vec3(1, 0, 0)), f.x),
                 mix(hash3(i + vec3(0, 1, 0)), hash3(i + vec3(1, 1, 0)), f.x), f.y),
             mix(mix(hash3(i + vec3(0, 0, 1)), hash3(i + vec3(1, 0, 1)), f.x),
                 mix(hash3(i + vec3(0, 1, 1)), hash3(i + vec3(1, 1, 1)), f.x), f.y), f.z);
}
float fbm(vec3 p) {
  float s = 0.0;
  float a = 0.5;
  for (int i = 0; i < 4; i++) { s += a * vnoise(p); p *= 2.03; a *= 0.5; }
  return s;
}
`;

export const sphereVertex = /* glsl */ `
varying vec3 vNormalV;
varying vec3 vViewPos;
varying vec3 vLocal;
void main() {
  vLocal = position;
  vec4 mv = modelViewMatrix * vec4(position, 1.0);
  vViewPos = mv.xyz;
  vNormalV = normalize(normalMatrix * normal);
  gl_Position = projectionMatrix * mv;
}
`;

/** Face arrière : assombrit l'intérieur (verre fumé) avec un léger reflet de bord. */
export const glassBackFragment = /* glsl */ `
uniform float uTime;
uniform float uTint;
varying vec3 vNormalV;
varying vec3 vViewPos;
${PALETTE}
void main() {
  vec3 v = normalize(-vViewPos);
  float facing = abs(dot(normalize(vNormalV), v));
  float rim = pow(1.0 - facing, 2.5);
  vec3 deep = vec3(0.004, 0.002, 0.014);
  float a = uTint * (0.88 - 0.45 * rim);
  float ang = atan(vNormalV.y, vNormalV.x);
  vec3 edge = orbPalette(ang / 6.28318 + uTime * 0.02) * rim * 0.20;
  gl_FragColor = vec4(deep + edge, a);
}
`;

/** Nébuleuse intérieure : bandes de couleur lentes, additives, très discrètes. */
export const nebulaFragment = /* glsl */ `
uniform float uTime;
uniform float uIntensity;
varying vec3 vNormalV;
varying vec3 vViewPos;
varying vec3 vLocal;
${PALETTE}
${NOISE}
void main() {
  vec3 v = normalize(-vViewPos);
  float facing = abs(dot(normalize(vNormalV), v));
  vec3 p = vLocal * 1.6 + vec3(0.0, uTime * 0.05, uTime * 0.03);
  float n = fbm(p + fbm(p * 0.7 + uTime * 0.04));
  float band = smoothstep(0.13, 0.0, abs(fract(n * 2.2 + vLocal.y * 0.6) - 0.5));
  band *= band;
  vec3 col = orbPalette(n * 1.3 + vLocal.x * 0.25 + uTime * 0.015);
  col = mix(col, vec3(0.08, 1.0, 0.35), smoothstep(0.62, 0.75, n) * 0.6);
  float body = band * (0.08 + 0.92 * pow(1.0 - facing, 2.2));
  gl_FragColor = vec4(col * body * uIntensity, 1.0);
}
`;

/** Face avant : bord irisé lumineux et reflet spéculaire doux (additif). */
export const glassFrontFragment = /* glsl */ `
uniform float uTime;
uniform float uRim;
varying vec3 vNormalV;
varying vec3 vViewPos;
${PALETTE}
void main() {
  vec3 n = normalize(vNormalV);
  vec3 v = normalize(-vViewPos);
  float facing = max(dot(n, v), 0.0);
  float fres = pow(1.0 - facing, 3.2);
  float ang = atan(n.y, n.x);
  vec3 iri = orbPalette(ang / 6.28318 * 1.0 + fres * 0.45 + uTime * 0.025);
  vec3 col = iri * fres * uRim * 0.55;
  // Fin liseré plus blanc au bord exact.
  col += vec3(1.0, 0.92, 1.0) * pow(1.0 - facing, 14.0) * uRim * 0.15;
  // Reflet spéculaire (lumière en haut à gauche), étiré.
  vec3 l = normalize(vec3(-0.55, 0.65, 0.55));
  float spec = pow(max(dot(reflect(-l, n), v), 0.0), 24.0);
  col += vec3(0.55, 0.45, 0.75) * spec * 0.10;
  gl_FragColor = vec4(col, 1.0);
}
`;

/** Halo diffus autour de la sphère (plan face caméra). */
export const haloVertex = /* glsl */ `
varying vec2 vUv;
void main() {
  vUv = uv * 2.0 - 1.0;
  gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
}
`;

export const haloFragment = /* glsl */ `
uniform float uTime;
uniform float uStrength;
uniform float uScale;
varying vec2 vUv;
${PALETTE}
void main() {
  float r = length(vUv) * uScale;
  float ang = atan(vUv.y, vUv.x);
  float outside = smoothstep(0.96, 1.02, r);
  float fall = exp(-pow(max(r - 1.0, 0.0) * 3.2, 1.25));
  vec3 col = orbPalette(ang / 6.28318 + uTime * 0.02 + 0.15);
  float a = outside * fall * uStrength * 0.2;
  gl_FragColor = vec4(col * a, 1.0);
}
`;

/** Points (fichiers) : cœur net, auréole douce, anneau de modification, losange pour une recherche. */
export const pointsVertex = /* glsl */ `
attribute vec3 aColor;
attribute vec3 aEdit;
attribute float aSize;
attribute float aKind;
uniform float uScale;
uniform float uMinSize;
varying vec3 vColor;
varying vec3 vEdit;
varying float vKind;
varying float vFade;
void main() {
  vColor = aColor;
  vEdit = aEdit;
  vKind = aKind;
  vec4 mv = modelViewMatrix * vec4(position, 1.0);
  float raw = aSize * uScale / -mv.z;
  gl_PointSize = max(raw, uMinSize);
  // Point agrandi jusqu'à la taille minimale : même énergie lumineuse, étalée.
  vFade = raw >= uMinSize ? 1.0 : (raw * raw) / (uMinSize * uMinSize);
  gl_Position = projectionMatrix * mv;
}
`;

export const pointsFragment = /* glsl */ `
varying vec3 vColor;
varying vec3 vEdit;
varying float vKind;
varying float vFade;
void main() {
  vec2 q = gl_PointCoord * 2.0 - 1.0;
  // vKind : 0 fichier (disque), 1 recherche (losange), 2 dossier regroupé (anneaux).
  float d = vKind > 0.5 && vKind < 1.5 ? (abs(q.x) + abs(q.y)) * 0.85 : length(q);
  if (d > 1.0) discard;
  float core = smoothstep(0.30, 0.05, d);
  float aura = exp(-d * d * 6.0) * 0.55;
  float ring = smoothstep(0.12, 0.0, abs(d - 0.62));
  if (vKind > 1.5) {
    // Amas : petit cœur et deux anneaux fins, sans disque plein.
    core = smoothstep(0.16, 0.04, d) * 0.8 + smoothstep(0.07, 0.0, abs(d - 0.45)) + smoothstep(0.07, 0.0, abs(d - 0.8)) * 0.7;
    aura *= 0.6;
  }
  vec3 col = vColor * (core * 1.4 + aura) + vec3(1.0) * core * 0.25 * length(vColor);
  col += vEdit * (ring * 1.6 + aura * 0.6);
  gl_FragColor = vec4(col * vFade, 1.0);
}
`;

/** Têtes d'agents et étincelles (sprites doux). */
export const sparkVertex = /* glsl */ `
attribute vec3 aColor;
attribute float aSize;
uniform float uScale;
uniform float uMinSize;
varying vec3 vColor;
varying float vFade;
void main() {
  vColor = aColor;
  vec4 mv = modelViewMatrix * vec4(position, 1.0);
  float raw = aSize * uScale / -mv.z;
  gl_PointSize = aSize > 0.0 ? max(raw, uMinSize) : 0.0;
  vFade = raw >= uMinSize ? 1.0 : (raw * raw) / (uMinSize * uMinSize);
  gl_Position = projectionMatrix * mv;
}
`;

export const sparkFragment = /* glsl */ `
varying vec3 vColor;
varying float vFade;
void main() {
  vec2 q = gl_PointCoord * 2.0 - 1.0;
  float d = length(q);
  if (d > 1.0) discard;
  float core = smoothstep(0.35, 0.0, d);
  float aura = exp(-d * d * 4.0);
  gl_FragColor = vec4((vColor * aura + vec3(1.0) * core * 0.9 * length(vColor) * 0.6) * vFade, 1.0);
}
`;

/** Liens fins (couleurs par sommet, additifs). */
export const linkVertex = /* glsl */ `
attribute vec3 aColor;
varying vec3 vColor;
void main() {
  vColor = aColor;
  gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
}
`;

export const linkFragment = /* glsl */ `
varying vec3 vColor;
void main() { gl_FragColor = vec4(vColor, 1.0); }
`;

/** Rubans des agents : bande face caméra, cœur blanc, bords colorés. */
export const ribbonVertex = /* glsl */ `
attribute float aSide;
attribute float aAlong;
varying float vSide;
varying float vAlong;
void main() {
  vSide = aSide;
  vAlong = aAlong;
  gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
}
`;

export const ribbonFragment = /* glsl */ `
uniform vec3 uColor;
uniform float uOpacity;
varying float vSide;
varying float vAlong;
void main() {
  float e = 1.0 - abs(vSide);
  float body = pow(e, 1.6);
  float core = pow(e, 10.0) * vAlong;
  float a = vAlong * vAlong * uOpacity;
  vec3 col = uColor * body * 1.2 + vec3(1.0) * core * 0.85;
  gl_FragColor = vec4(col * a, 1.0);
}
`;

/** Cœur d'activité : lueur douce au centre, qui monte avec les visites récentes. */
export const coreFragment = /* glsl */ `
uniform float uTime;
uniform float uLevel;
varying vec2 vUv;
${PALETTE}
void main() {
  float r = length(vUv);
  float g = exp(-r * r * 14.0);
  vec3 col = mix(orbPalette(uTime * 0.03 + 0.4), vec3(1.0), 0.35);
  gl_FragColor = vec4(col * g * uLevel, 1.0);
}
`;
