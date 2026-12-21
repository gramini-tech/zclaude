// zclaude's mark, drawn from the same pixel font as the terminal banner: the
// wordmark for the website, and the "Z" as the icon every zclaude page shows in
// its browser tab and the VS Code extension shows in its list, so zclaude's
// windows can be found among many. One source: scripts/render-logo.js writes
// the committed files from here, and a contract test holds them to it.

import { deflateSync } from "node:zlib";

import { GLYPHS, GROUPS, layout, PALETTE, WORDMARK } from "./font.js";

const UNIT = 10;
/** @param {ReadonlyArray<number>} rgb */
const hex = (rgb) => `#${rgb.map((channel) => channel.toString(16).padStart(2, "0")).join("")}`;

/** Merge horizontal runs of equal pixel values into rects. */
function runs(grid) {
  const out = [];
  for (const [y, row] of grid.entries()) {
    let x = 0;
    while (x < row.length) {
      const value = row[x];
      let end = x + 1;
      while (end < row.length && row[end] === value) end += 1;
      if (value !== 0) out.push({ x, y, length: end - x, value });
      x = end;
    }
  }
  return out;
}

function rects(grid, fillFor) {
  return runs(grid)
    .map(
      ({ x, y, length, value }) =>
        `<rect x="${x * UNIT}" y="${y * UNIT}" width="${length * UNIT}" height="${UNIT}" fill="${fillFor(value)}"/>`,
    )
    .join("");
}

/**
 * @param {string} id
 * @param {ReadonlyArray<number>} span start and end column
 * @param {ReadonlyArray<ReadonlyArray<number>>} colors from and to RGB
 */
function gradient(id, span, colors) {
  const [start, end] = span;
  const [from, to] = colors;
  return `<linearGradient id="${id}" gradientUnits="userSpaceOnUse" x1="${start * UNIT}" y1="0" x2="${end * UNIT}" y2="0"><stop offset="0" stop-color="${hex(from)}"/><stop offset="1" stop-color="${hex(to)}"/></linearGradient>`;
}

export function logoSvg() {
  const { grid, width, height, spans } = layout(WORDMARK, { shadow: true });
  const fill = (value) => {
    if (value === -1) return "#6b6b78";
    return value === GROUPS.z ? "url(#zclaude-z)" : "url(#zclaude-claude)";
  };
  const shadowGrid = grid.map((row) => row.map((value) => (value === -1 ? -1 : 0)));
  const letterGrid = grid.map((row) => row.map((value) => Math.max(value, 0)));
  return [
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width * UNIT} ${height * UNIT}" width="${width * UNIT}" height="${height * UNIT}" role="img" aria-label="zclaude" shape-rendering="crispEdges">`,
    "<title>zclaude</title>",
    `<defs>${gradient("zclaude-z", spans[GROUPS.z], PALETTE.z)}${gradient("zclaude-claude", spans[GROUPS.claude], PALETTE.claude)}</defs>`,
    `<g opacity="0.45">${rects(shadowGrid, fill)}</g>`,
    `<g>${rects(letterGrid, fill)}</g>`,
    "</svg>",
    "",
  ].join("\n");
}

/** The card the icon sits on, #16151c. */
const CARD = Object.freeze([22, 21, 28]);

/** The "Z" on a 12-unit card, as a grid (1 = the letter), and where the letter's columns are. */
function iconGrid() {
  const glyph = GLYPHS.z.slice(4);
  const size = 12;
  const offset = 2;
  const grid = Array.from({ length: size }, () => Array.from({ length: size }, () => 0));
  for (const [y, row] of glyph.entries()) {
    for (const [x, pixel] of [...row].entries()) {
      if (pixel === "#") grid[y + offset][x + offset] = 1;
    }
  }
  return { grid, size, offset, width: glyph[0].length };
}

export function faviconSvg() {
  const { grid, size, offset, width } = iconGrid();
  return [
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${size * UNIT} ${size * UNIT}" shape-rendering="crispEdges">`,
    `<defs>${gradient("zclaude-fav", [offset, offset + width], PALETTE.z)}</defs>`,
    `<rect width="${size * UNIT}" height="${size * UNIT}" rx="${2 * UNIT}" fill="${hex(CARD)}"/>`,
    rects(grid, () => "url(#zclaude-fav)"),
    "</svg>",
    "",
  ].join("\n");
}

/** The icon as a data URL for a page's `<link rel="icon">`: no request, so it works on a listener about to close. */
export function faviconDataUrl() {
  return `data:image/svg+xml,${encodeURIComponent(faviconSvg().trim())}`;
}

/** CRC-32 as PNG uses it (the reversed IEEE polynomial, 0xEDB88320), all in decimal. */
const CRC_POLY = 3_988_292_384;
const ALL_ONES = 4_294_967_295;
/** "\x89PNG\r\n\x1A\n". */
const PNG_SIGNATURE = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);

const CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k += 1) c = c & 1 ? CRC_POLY ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});

function crc32(bytes) {
  let c = ALL_ONES;
  for (const byte of bytes) c = CRC_TABLE[(c ^ byte) & 255] ^ (c >>> 8);
  return (c ^ ALL_ONES) >>> 0;
}

/** One PNG chunk: length, type, data, and the CRC of type and data. */
function chunk(type, data) {
  const typed = Buffer.concat([Buffer.from(type, "latin1"), data]);
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length, 0);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(typed), 0);
  return Buffer.concat([length, typed, crc]);
}

/**
 * The icon as a PNG, for the VS Code extension, which takes no SVG: the same
 * grid and colours as faviconSvg, `margin` pixels of transparency around it.
 * @param {number} [scale] pixels per grid unit
 * @param {number} [margin]
 * @returns {Buffer}
 */
export function iconPng(scale = 10, margin = 4) {
  const { grid, size, offset, width } = iconGrid();
  const card = size * scale;
  const side = card + 2 * margin;
  const radius = 2 * scale;
  const [from, to] = PALETTE.z;
  /** Inside the card's rounded corners, measured at the pixel's centre. */
  const onCard = (x, y) => {
    const cx = Math.min(Math.max(x, radius), card - radius);
    const cy = Math.min(Math.max(y, radius), card - radius);
    return (x - cx) ** 2 + (y - cy) ** 2 <= radius ** 2;
  };
  /** The colour of the letter at grid column `u`, along its gradient. */
  const letterAt = (u) => {
    const t = Math.min(1, Math.max(0, (u - offset) / width));
    return from.map((channel, index) => Math.round(channel + (to[index] - channel) * t));
  };
  /** One pixel, RGBA: clear off the card, the letter's colour on it, the card's elsewhere. */
  const pixel = (x, y) => {
    if (x < 0 || y < 0 || x >= card || y >= card || !onCard(x + 0.5, y + 0.5)) return [0, 0, 0, 0];
    const letter = grid[Math.floor(y / scale)][Math.floor(x / scale)] === 1;
    return [...(letter ? letterAt(x / scale) : CARD), 255];
  };
  const rows = [];
  for (let py = 0; py < side; py += 1) {
    const row = [0];
    for (let px = 0; px < side; px += 1) row.push(...pixel(px - margin, py - margin));
    rows.push(Buffer.from(row));
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(side, 0);
  header.writeUInt32BE(side, 4);
  header.set([8, 6, 0, 0, 0], 8);
  const pixels = deflateSync(Buffer.concat(rows), { level: 9 });
  return Buffer.concat([PNG_SIGNATURE, chunk("IHDR", header), chunk("IDAT", pixels), chunk("IEND", Buffer.alloc(0))]);
}
