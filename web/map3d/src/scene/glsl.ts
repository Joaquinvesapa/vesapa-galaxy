/* Shared pieces of shader. */

export const NOISE = /* glsl */ `
float hash1(vec3 p) {
  uvec3 q = uvec3(ivec3(floor(p))) * uvec3(1597334673u, 3812015801u, 2798796415u);
  uint n = (q.x ^ q.y ^ q.z) * 1597334673u;
  n ^= n >> 15; n *= 2246822519u; n ^= n >> 13;
  return float(n) * (1.0 / 4294967295.0);
}
vec3 hash3(vec3 p) { return vec3(hash1(p), hash1(p + 57.0), hash1(p + 113.0)); }
float noise(vec3 p) {
  vec3 i = floor(p), f = fract(p);
  f = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  return mix(
    mix(mix(hash1(i), hash1(i + vec3(1, 0, 0)), f.x), mix(hash1(i + vec3(0, 1, 0)), hash1(i + vec3(1, 1, 0)), f.x), f.y),
    mix(mix(hash1(i + vec3(0, 0, 1)), hash1(i + vec3(1, 0, 1)), f.x), mix(hash1(i + vec3(0, 1, 1)), hash1(i + vec3(1, 1, 1)), f.x), f.y),
    f.z);
}
// From -1 to 1.
float fbm(vec3 p) {
  float v = 0.0, a = 0.5;
  for (int i = 0; i < OCTAVES; i++) { v += a * (noise(p) * 2.0 - 1.0); p = p * 2.03 + 17.1; a *= 0.5; }
  return v;
}
// Dark gradients show steps on a screen of 8 bits. A grain smaller than one step hides them.
vec3 dither(vec3 c) { return c + (hash1(vec3(gl_FragCoord.xy, 3.0)) - 0.5) / 255.0; }
`;

export const BODY_VERTEX = /* glsl */ `
varying vec3 vObj;
varying vec3 vNormalW;
varying vec3 vPosW;
varying vec3 vNormalV;
varying vec3 vPosV;
void main() {
  vObj = normalize(position);
  vec4 w = modelMatrix * vec4(position, 1.0);
  vPosW = w.xyz;
  vNormalW = normalize(mat3(modelMatrix) * normal);
  vec4 v = viewMatrix * w;
  vPosV = v.xyz;
  vNormalV = normalize(normalMatrix * normal);
  gl_Position = projectionMatrix * v;
}
`;

/* One program for the eight planets, and for the plain one of a project that has none. KIND picks the surface when it is compiled. p1 light, p2 body, p3 dark, p4 marks. */
export const PLANET_FRAGMENT = /* glsl */ `
uniform vec3 p1, p2, p3, p4, uBase, uText, uGold, uSun, uRing, uCenter;
uniform float uTime, uDetail, uDim, uRadius, uFade;
uniform mat3 uAxes;
varying vec3 vObj, vNormalW, vPosW, vNormalV, vPosV;
${NOISE}
float aa;
float strip(float l, float at, float w, float soft) { float e = soft + aa; return smoothstep(w * 0.5 + e, w * 0.5 - e, abs(l - at)); }
vec3 spinY(vec3 p, float a) { float c = cos(a), s = sin(a); return vec3(c * p.x + s * p.z, p.y, c * p.z - s * p.x); }

// Bowls with a raised edge. x: height, y: how deep inside a bowl.
vec2 craters(vec3 p, float scale, float amount) {
  vec3 q = p * scale, c = floor(q);
  float h = 0.0, bowl = 0.0;
  for (int x = -1; x <= 1; x++) for (int y = -1; y <= 1; y++) for (int z = -1; z <= 1; z++) {
    vec3 cell = c + vec3(x, y, z), r = hash3(cell);
    if (r.x > amount) continue;
    float size = 0.2 + 0.42 * r.y * r.y, d = length(q - (cell + 0.2 + 0.6 * hash3(cell + 9.0))) / size;
    if (d > 1.5) continue;
    h += (smoothstep(0.35, 1.0, d) - 1.0) * step(d, 1.0) * size * 0.8 + smoothstep(1.5, 1.0, d) * step(1.0, d) * size * 0.26 + step(d, 1.0) * size * 0.26;
    bowl = max(bowl, smoothstep(1.0, 0.7, d));
  }
  return vec2(h, bowl);
}

#if KIND == 7
float relief(vec3 p) { return craters(p, 2.3, 0.6).x * 0.13 + craters(p + 3.0, 5.2, 0.55).x * 0.05 * uDetail + fbm(p * 7.0) * 0.012; }
#elif KIND == 5
float canyon(vec3 p) { float l = p.y + 0.06 + 0.05 * fbm(p * 5.0); return smoothstep(0.05, 0.0, abs(l)) * smoothstep(0.15, 0.5, p.x) ; }
float relief(vec3 p) { return fbm(p * 2.6) * 0.03 + craters(p + 8.0, 4.0, 0.35).x * 0.035 * uDetail - canyon(p) * 0.03; }
#elif KIND == 4
float land(vec3 p) { return fbm(p * 1.55 + 6.7) + 0.05 * fbm(p * 6.0) - 0.03; }
float relief(vec3 p) { float l = land(p); return smoothstep(0.03, 0.5, l) * (0.03 + 0.008 * fbm(p * 9.0) * uDetail); }
#endif

void main() {
  if (uFade < 0.999 && hash1(vec3(gl_FragCoord.xy, 1.0)) > uFade) discard;
  vec3 p = vObj, n = normalize(vNormalW), v = normalize(cameraPosition - vPosW);
  float t = uTime, lat = p.y;
  aa = fwidth(lat) * 0.7;
  vec3 c = p2;
  // Fine streaks along the parallels, only when the planet is close enough to see them.
  float grain = fbm(vec3(p.x * 3.0, p.y * 26.0, p.z * 3.0) + vec3(t * 0.03, 0.0, 0.0)) * uDetail;

#if KIND == 0 // Saturno
  float l = lat + 0.012 * fbm(vec3(p.xz * 3.0, lat * 4.0 + t * 0.01));
  c = mix(p1, p2, smoothstep(-0.5, 0.75, -lat));
  c = mix(c, p1, 0.7 * strip(l, 0.12, 0.13, 0.03));
  c = mix(c, p3, 0.6 * strip(l, 0.52, 0.14, 0.012));
  c = mix(c, p2, 0.65 * strip(l, 0.31, 0.09, 0.012));
  c = mix(c, p3, 0.5 * strip(l, -0.4, 0.2, 0.015));
  c = mix(c, p3, 0.35 * strip(l, -0.12, 0.05, 0.01));
  c = mix(c, p3, 0.55 * smoothstep(0.78, 0.94, abs(l)));
  c *= 1.0 + 0.09 * grain;
#elif KIND == 1 // Júpiter
  vec3 q = p + vec3(t * 0.012, 0.0, 0.0);
  float curl = fbm(vec3(q.x * 4.5, q.y * 9.0, q.z * 4.5));
  float l = lat + 0.03 * fbm(vec3(q.xz * 3.2, lat * 5.0)) + 0.016 * curl * uDetail;
  float lon = atan(p.z, p.x) - 0.6;
  vec2 s = vec2(lon * sqrt(1.0 - lat * lat) / 0.33, (lat + 0.34) / 0.17);
  float spot = length(s);
  l += 0.05 * smoothstep(1.9, 0.9, spot) * sign(s.y); // the bands make room for the spot
  c = mix(p1, p2, 0.35 + 0.35 * curl);
  c = mix(c, p3, 0.72 * strip(l, 0.72, 0.17, 0.012));
  c = mix(c, p4, 0.8 * strip(l, 0.35, 0.2, 0.012));
  c = mix(c, p1, 0.8 * strip(l, 0.05, 0.2, 0.02));
  c = mix(c, p4, 0.85 * strip(l, -0.24, 0.2, 0.012));
  c = mix(c, p3, 0.35 * strip(l, 0.35, 0.05, 0.01) + 0.4 * strip(l, -0.2, 0.04, 0.01));
  c = mix(c, p3, 0.7 * strip(l, -0.63, 0.13, 0.012));
  c = mix(c, p3, 0.55 * smoothstep(0.84, 0.95, abs(l)));
  c *= 1.0 + 0.13 * grain + 0.07 * curl * uDetail;
  float a = atan(s.y, s.x), swirl = sin(a * 2.0 + spot * 9.0 - t * 0.35);
  c = mix(c, p1, smoothstep(1.32, 1.12, spot));
  c = mix(c, mix(p4, p3, 0.35 + 0.2 * swirl * smoothstep(0.1, 0.4, spot)), smoothstep(1.0 + aa * 6.0, 0.93, spot));
  c = mix(c, p1, 0.55 * smoothstep(0.75, 0.95, swirl) * smoothstep(0.9, 0.7, spot) * smoothstep(0.15, 0.3, spot) * uDetail);
#elif KIND == 2 // Neptuno
  float w = fbm(vec3(p.x * 2.2 + t * 0.02, lat * 5.0, p.z * 2.2));
  float l = lat + 0.07 * w;
  c = mix(p2, p1, smoothstep(-0.6, 0.55, l));
  c = mix(c, p1, 0.6 * strip(l, 0.45, 0.12, 0.03));
  c = mix(c, p3, 0.6 * strip(l, -0.42, 0.2, 0.04));
  c = mix(c, p3, 0.45 * strip(l, 0.08, 0.07, 0.03));
  vec2 s = vec2((atan(p.z, p.x) - 0.75) * sqrt(1.0 - lat * lat) / 0.3, (lat + 0.12) / 0.13);
  c = mix(c, mix(p3, uBase, 0.25), 0.9 * smoothstep(1.05, 0.85, length(s)));
  float high = fbm(vec3(p.x * 2.6 + t * 0.03, lat * 30.0, p.z * 2.6) + 5.0);
  c = mix(c, uText, 0.42 * smoothstep(0.3, 0.46, high) * smoothstep(0.75, 0.4, abs(lat)));
  c = mix(c, uText, 0.5 * strip(length(s), 1.18, 0.12, 0.05) * step(s.y, -0.25));
  c *= 1.0 + 0.07 * grain;
#elif KIND == 3 // Urano
  float l = lat + 0.01 * fbm(p * 3.0);
  c = mix(p2, p1, smoothstep(-0.2, 0.9, l));
  c = mix(c, p1, 0.55 * strip(l, 0.38, 0.24, 0.03));
  c = mix(c, p3, 0.3 * strip(l, -0.3, 0.16, 0.03));
  c = mix(c, p3, 0.18 * strip(l, 0.08, 0.05, 0.02));
  float high = fbm(vec3(p.x * 2.4 + t * 0.02, lat * 24.0, p.z * 2.4) + 11.0);
  c = mix(c, uText, 0.4 * smoothstep(0.32, 0.46, high));
#elif KIND == 4 // Tierra
  float g = land(p), e = fwidth(g) + 0.004;
  c = mix(p2, p1, 0.4 * smoothstep(-0.22, 0.03, g));
  c = mix(c, mix(p4, p3, 0.35 * smoothstep(0.1, 0.35, g)), smoothstep(0.03 - e, 0.03 + e, g));
  c = mix(c, uText, 0.65 * smoothstep(0.915, 0.935, abs(lat) + 0.03 * fbm(p * 5.0)));
  float clouds = fbm(vec3(p.x * 2.2 + t * 0.015, lat * 6.0, p.z * 2.2) + 0.5 * fbm(p * 4.0 + t * 0.01));
  c = mix(c, uText, 0.6 * smoothstep(0.16, 0.36, clouds));
#elif KIND == 5 // Marte
  float g = fbm(p * vec3(1.9, 3.4, 1.9) + 2.2);
  c = mix(p2, p1, 0.5 + 0.9 * fbm(p * 2.6 + 9.0));
  c = mix(c, p3, 0.75 * smoothstep(0.1, 0.17, g));
  c = mix(c, p3, 0.6 * canyon(p));
  c = mix(c, uText, 0.55 * smoothstep(0.935, 0.95, lat + 0.02 * fbm(p * 6.0)) + 0.4 * smoothstep(0.955, 0.965, -lat + 0.02 * fbm(p * 6.0)));
#elif KIND == 6 // Venus
  float w = fbm(p * vec3(1.5, 2.6, 1.5) + vec3(t * 0.012, 0.0, 0.0));
  float l = lat + 0.2 * w + 0.05 * sin(atan(p.z, p.x) * 2.0);
  c = mix(p2, p1, 0.55);
  c = mix(c, p2, 0.8 * strip(l, 0.55, 0.22, 0.03));
  c = mix(c, p3, 0.55 * strip(l, 0.27, 0.07, 0.015));
  c = mix(c, p2, 0.7 * strip(l, -0.05, 0.16, 0.03));
  c = mix(c, p3, 0.55 * strip(l, -0.34, 0.09, 0.015));
  c = mix(c, p2, 0.7 * strip(l, -0.66, 0.2, 0.03));
  c *= 1.0 + 0.05 * grain;
#elif KIND == 7 // Mercurio
  float bowl = max(craters(p, 2.3, 0.6).y, 0.7 * craters(p + 3.0, 5.2, 0.55).y * uDetail);
  c = mix(p2, p1, 0.5 + 0.8 * fbm(p * 2.3));
  c = mix(c, p3, 0.62 * bowl);
#elif KIND == 8 // without a name
  c = mix(p2, p1, 0.35 + 0.6 * fbm(p * 1.9 + 3.0));
  c = mix(c, p3, 0.5 * smoothstep(0.05, 0.3, fbm(p * 3.1 + 12.0)));
#endif

#if KIND == 4 || KIND == 5 || KIND == 7
  // Relief: the light leans on the slopes of the ground.
  float h = relief(p), k = 0.012;
  vec3 ex = normalize(cross(p, vec3(0.31, 0.9, 0.2))), ey = cross(p, ex);
  vec2 slope = vec2(relief(normalize(p + ex * k)) - h, relief(normalize(p + ey * k)) - h) / k;
  n = normalize(n - uAxes * (ex * slope.x + ey * slope.y));
#endif

  float sun = dot(n, uSun), day = smoothstep(-0.16, 0.62, sun);
#ifdef RINGS
  // The rings throw their shadow on the planet.
  float tr = dot(uCenter - vPosW, uRing) / dot(uSun, uRing);
  if (tr > 0.0) {
    float rr = length(vPosW + uSun * tr - uCenter) / uRadius, w = fwidth(rr) + 0.012;
    float cover = smoothstep(1.37 - w, 1.37 + w, rr) * smoothstep(1.94 + w, 1.94 - w, rr) * (1.0 - 0.75 * strip(rr, 1.77, 0.09, 0.015)) * (1.0 - 0.6 * strip(rr, 1.49, 0.05, 0.015));
    day *= 1.0 - 0.72 * cover;
  }
#endif
  float ndv = max(0.0, dot(normalize(vNormalW), v));
  vec3 night = mix(uBase, c, 0.17);
  vec3 col = mix(night, c * (0.9 + 0.1 * ndv), day);
#if KIND == 4
  // Cities: small lamps, and only at night.
  vec3 cq = p * 34.0; vec3 ci = floor(cq);
  float lamp = step(0.93, hash1(ci)) * smoothstep(0.42, 0.1, length(fract(cq) - 0.5)) * step(0.06, land(p)) * step(abs(lat), 0.8);
  col = mix(col, uGold, 0.75 * lamp * smoothstep(0.16, 0.0, day) * uDetail);
#endif
  // A thin edge, like the outline of the drawings, so that the night side never gets lost in the sky.
  float edge = smoothstep(0.34, 0.0, ndv);
  col = mix(col, p1, edge * edge * (0.16 + 0.42 * day));
  gl_FragColor = vec4(dither(mix(uBase, col, uDim)), 1.0);
}
`;

export const RING_FRAGMENT = /* glsl */ `
uniform vec3 p1, p2, p3, uBase, uSun, uCenter, uText;
uniform float uRadius, uDim, uDetail, uFade;
varying vec3 vPosW;
${NOISE}
float strip(float l, float at, float w, float e) { return smoothstep(w * 0.5 + e, w * 0.5 - e, abs(l - at)); }
void main() {
  vec3 d = vPosW - uCenter;
  float r = length(d) / uRadius, e = fwidth(r) * 0.8 + 0.002;
  float groove = (noise(vec3(r * 90.0, 1.0, 1.0)) - 0.5) * 0.5 + (noise(vec3(r * 260.0, 2.0, 1.0)) - 0.5) * 0.4;
#ifdef THIN
  vec3 c = p1;
  float a = strip(r, 1.6, 0.05, e) + 0.35 * strip(r, 1.48, 0.012, e);
#else
  float x = strip(r, 1.42, 0.09, e), y = strip(r, 1.62, 0.2, e), z = strip(r, 1.88, 0.11, e);
  vec3 c = p3 * x + p1 * y + p2 * z;
  float a = 0.85 * x + y + 0.92 * z;
  c /= max(x + y + z, 1e-3);
  c *= 1.0 + groove * 0.42 * uDetail;
#endif
  if (a < 0.01) discard;
  // The planet throws its shadow on them.
  float along = dot(-d, uSun);
  float miss = length(d + uSun * along) / uRadius;
  float lit = along < 0.0 ? 1.0 : smoothstep(0.97, 1.03, miss);
  c = mix(mix(uBase, c, 0.2), c, lit);
  gl_FragColor = vec4(dither(mix(uBase, c, uDim)), a * uFade);
}
`;
