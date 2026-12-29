import fs from 'node:fs';
import path from 'node:path';

// 11x11 pixel-art Z bitmap
const grid = [
  '11111111111',
  '11111111111',
  '00000001110',
  '00000011100',
  '00000111000',
  '00001110000',
  '00011100000',
  '00111000000',
  '01110000000',
  '11111111111',
  '11111111111',
];

const stops = [
  [103, 232, 249], // cyan #67e8f9
  [96, 165, 250],  // electric blue #60a5fa
  [129, 140, 248], // indigo #818cf8
  [192, 132, 252], // violet #c084fc
];

function lerpColor(t) {
  const scaled = Math.max(0, Math.min(1, t)) * (stops.length - 1);
  const i = Math.min(stops.length - 2, Math.floor(scaled));
  const f = scaled - i;
  const c = [0, 1, 2].map((k) => Math.round(stops[i][k] + (stops[i + 1][k] - stops[i][k]) * f));
  return '#' + c.map((v) => v.toString(16).padStart(2, '0')).join('');
}

const cell = 14;
const gap = 2;
const pad = 30;
const size = grid.length * cell + pad * 2;
const rects = [];

for (let y = 0; y < grid.length; y++) {
  for (let x = 0; x < grid[y].length; x++) {
    if (grid[y][x] !== '1') continue;
    const t = (x + y) / ((grid.length - 1) * 2);
    const col = lerpColor(t);
    const rx = pad + x * cell + gap / 2;
    const ry = pad + y * cell + gap / 2;
    const s = cell - gap;
    rects.push(`    <rect x="${rx}" y="${ry}" width="${s}" height="${s}" rx="3" fill="${col}"/>`);
    rects.push(`    <rect x="${rx + 1.5}" y="${ry + 1.2}" width="${s - 3}" height="2.2" rx="1" fill="#ffffff" fill-opacity="0.34"/>`);
  }
}

const svg = `<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${size} ${size}" width="${size}" height="${size}" role="img" aria-label="Zyra pixel gradient Z logo">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#0f172a"/>
      <stop offset="52%" stop-color="#070a14"/>
      <stop offset="100%" stop-color="#171230"/>
    </linearGradient>
    <linearGradient id="ring" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#67e8f9" stop-opacity="0.72"/>
      <stop offset="50%" stop-color="#60a5fa" stop-opacity="0.36"/>
      <stop offset="100%" stop-color="#c084fc" stop-opacity="0.72"/>
    </linearGradient>
    <filter id="glow" x="-30%" y="-30%" width="160%" height="160%">
      <feGaussianBlur stdDeviation="4.5" result="blur"/>
      <feMerge>
        <feMergeNode in="blur"/>
        <feMergeNode in="SourceGraphic"/>
      </feMerge>
    </filter>
  </defs>
  <rect x="4" y="4" width="${size - 8}" height="${size - 8}" rx="46" fill="url(#bg)" stroke="url(#ring)" stroke-width="3"/>
  <g filter="url(#glow)">
${rects.join('\n')}
  </g>
</svg>
`;

const outPath = path.join('docs', 'logo.svg');
fs.mkdirSync(path.dirname(outPath), { recursive: true });
fs.writeFileSync(outPath, svg, 'utf8');
console.log(`Generated ${outPath} (${svg.length} bytes, ${rects.length / 2} pixels)`);
