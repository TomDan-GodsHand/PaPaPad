#!/usr/bin/env node
/**
 * PaPaPad Plymouth 开机/关机动画帧生成器（零外部依赖，纯 Node.js）。
 *
 * 读取 assets/logo.png，用 2D 连通域自动拆分 7 个手绘字母与 4 颗手绘墨点，
 * 按「怪诞定格（10fps）」参数通过双线性插值仿射变换（平移/旋转/斜切/挤压拉伸 +
 * 随机闪隐/暖白闪光/橙红残影）渲染出局部居中 PNG 帧序列，输出到 plymouth/papapad/frames/。
 *
 * 用法：
 *   node scripts/generate-plymouth-frames.mjs
 */

import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..");
const LOGO_PATH = path.join(REPO_ROOT, "assets", "logo.png");
const OUT_DIR = path.join(REPO_ROOT, "plymouth", "papapad", "frames");

// 画布参数：原生 640x264 匹配 Surface 逻辑屏宽（1368*0.46≈630），Plymouth 跳过软件缩放，首帧提速 ~0.8s
const CANVAS_W = 640;
const CANVAS_H = 264;
const LOGO_SCALE = 0.54; // 1000*0.54 = 540px 宽，四周留足怪异跳动与残影余量

const INTRO_FRAMES = 10; // 1.0s @ 10fps：乱序闪现入场
const LOOP_FRAMES = 16;  // 1.6s @ 10fps：原地怪异跳动闪现循环

// 「怪诞定格」预设参数（与预览版完全一致）
const PRESET = {
  fps: 10,
  jumpX: 11,
  jumpY: 22,
  rotDeg: 13,
  skew: 0.14,
  squash: 0.24,
  blinkChance: 0.085,
  flashChance: 0.09,
  ghostChance: 0.16,
  dotAmp: 20,
  burstEvery: 22,
};

const ENTRY_ORDER = [2, 0, 5, 3, 6, 1, 4];

// ── PNG 解码 / 编码（标准 RGBA8，无外部依赖） ──────────────────────────────

function paeth(a, b, c) {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
}

function decodePng(filePath) {
  const buf = fs.readFileSync(filePath);
  const w = buf.readUInt32BE(16);
  const h = buf.readUInt32BE(20);
  const colorType = buf[25];
  if (colorType !== 6) {
    throw new Error(`仅支持 RGBA8 PNG（colorType=6），当前为 ${colorType}`);
  }
  let off = 8;
  const idat = [];
  while (off < buf.length) {
    const len = buf.readUInt32BE(off);
    const type = buf.toString("ascii", off + 4, off + 8);
    if (type === "IDAT") idat.push(buf.subarray(off + 8, off + 8 + len));
    off += 12 + len;
  }
  const raw = zlib.inflateSync(Buffer.concat(idat));
  const stride = w * 4;
  const px = Buffer.alloc(w * h * 4);
  for (let y = 0; y < h; y++) {
    const filter = raw[y * (stride + 1)];
    for (let x = 0; x < stride; x++) {
      const val = raw[y * (stride + 1) + 1 + x];
      const a = x >= 4 ? px[y * stride + x - 4] : 0;
      const b = y > 0 ? px[(y - 1) * stride + x] : 0;
      const c = x >= 4 && y > 0 ? px[(y - 1) * stride + x - 4] : 0;
      let r = val;
      if (filter === 1) r = (val + a) & 255;
      else if (filter === 2) r = (val + b) & 255;
      else if (filter === 3) r = (val + ((a + b) >> 1)) & 255;
      else if (filter === 4) r = (val + paeth(a, b, c)) & 255;
      px[y * stride + x] = r;
    }
  }
  return { w, h, data: px };
}

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length, 0);
  const typeBuf = Buffer.from(type, "ascii");
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 0);
  return Buffer.concat([len, typeBuf, data, crcBuf]);
}

function encodePng(w, h, rgba) {
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;

  // Sub filter 压缩率更高
  const stride = w * 4;
  const raw = Buffer.alloc(h * (stride + 1));
  for (let y = 0; y < h; y++) {
    const rowOut = y * (stride + 1);
    const rowIn = y * stride;
    raw[rowOut] = 1; // Sub
    for (let x = 0; x < stride; x++) {
      const a = x >= 4 ? rgba[rowIn + x - 4] : 0;
      raw[rowOut + 1 + x] = (rgba[rowIn + x] - a) & 255;
    }
  }
  const compressed = zlib.deflateSync(raw, { level: 9 });
  return Buffer.concat([
    sig,
    pngChunk("IHDR", ihdr),
    pngChunk("IDAT", compressed),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

// ── 2D 连通域切分 7 个字母 + 4 个墨点 ───────────────────────────────────────

function segmentLogo({ w, h, data }) {
  const vis = new Uint8Array(w * h);
  const qx = new Int32Array(w * h);
  const qy = new Int32Array(w * h);
  const comps = [];

  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const idx = y * w + x;
      if (vis[idx] || data[idx * 4 + 3] <= 25) continue;
      let head = 0, tail = 0;
      qx[tail] = x; qy[tail] = y; tail++;
      vis[idx] = 1;
      let minX = x, maxX = x, minY = y, maxY = y;
      const pixels = [];
      while (head < tail) {
        const cx = qx[head], cy = qy[head]; head++;
        pixels.push(cx, cy);
        if (cx < minX) minX = cx;
        if (cx > maxX) maxX = cx;
        if (cy < minY) minY = cy;
        if (cy > maxY) maxY = cy;
        for (let dy = -1; dy <= 1; dy++) {
          for (let dx = -1; dx <= 1; dx++) {
            if (!dx && !dy) continue;
            const nx = cx + dx, ny = cy + dy;
            if (nx < 0 || nx >= w || ny < 0 || ny >= h) continue;
            const nidx = ny * w + nx;
            if (!vis[nidx] && data[nidx * 4 + 3] > 25) {
              vis[nidx] = 1;
              qx[tail] = nx; qy[tail] = ny; tail++;
            }
          }
        }
      }
      comps.push({ minX, maxX, minY, maxY, pixels, count: pixels.length / 2 });
    }
  }

  comps.sort((a, b) => a.minX - b.minX);
  let letterIdx = 0;

  return comps.map((c) => {
    const pad = 2;
    const sw = c.maxX - c.minX + 1 + pad * 2;
    const sh = c.maxY - c.minY + 1 + pad * 2;
    const normal = new Uint8Array(sw * sh * 4);
    const flash = new Uint8Array(sw * sh * 4);
    const ghost = new Uint8Array(sw * sh * 4);

    for (let i = 0; i < c.pixels.length; i += 2) {
      const px = c.pixels[i], py = c.pixels[i + 1];
      const src = (py * w + px) * 4;
      const dst = ((py - c.minY + pad) * sw + (px - c.minX + pad)) * 4;
      const r = data[src], g = data[src + 1], b = data[src + 2], a = data[src + 3];

      normal[dst] = r;
      normal[dst + 1] = g;
      normal[dst + 2] = b;
      normal[dst + 3] = a;

      flash[dst] = Math.min(255, r + 90);
      flash[dst + 1] = Math.min(255, g + 115);
      flash[dst + 2] = Math.min(255, b + 140);
      flash[dst + 3] = a;

      ghost[dst] = 255;
      ghost[dst + 1] = 100;
      ghost[dst + 2] = 35;
      ghost[dst + 3] = Math.round(a * 0.42);
    }

    const isDot = c.count < 500;
    const orderIdx = isDot ? 7 : ENTRY_ORDER[letterIdx++ % ENTRY_ORDER.length];

    return {
      normal,
      flash,
      ghost,
      w: sw,
      h: sh,
      minX: c.minX - pad,
      minY: c.minY - pad,
      cx: (c.minX + c.maxX) / 2,
      cy: (c.minY + c.maxY) / 2,
      isDot,
      orderIdx,
    };
  });
}

// ── 双线性插值仿射合成 ───────────────────────────────────────────────────────

function hash(n) {
  const x = Math.sin(n * 127.1 + 311.7) * 43758.5453123;
  return x - Math.floor(x);
}

/**
 * 将源 sprite 经平移、旋转、斜切、缩放后混合到目标 RGBA buffer。
 * 变换矩阵：T(tx, ty) * R(rot) * SkewX(skx) * S(sx, sy) * T(-pivotX, -pivotY)
 */
function blitAffine(dst, dw, dh, src, sw, sh, pivotX, pivotY, tx, ty, rot, skx, sx, sy) {
  const cos = Math.cos(rot);
  const sin = Math.sin(rot);
  // M = R * SkewX * S
  // [ cos  -sin ] [ 1  skx ] [ sx  0  ] = [ cos*sx   (cos*skx - sin)*sy ]
  // [ sin   cos ] [ 0   1  ] [ 0   sy ]   [ sin*sx   (sin*skx + cos)*sy ]
  const a = cos * sx;
  const b = (cos * skx - sin) * sy;
  const c = sin * sx;
  const d = (sin * skx + cos) * sy;
  const det = a * d - b * c;
  if (Math.abs(det) < 1e-6) return;

  const invA = d / det;
  const invB = -b / det;
  const invC = -c / det;
  const invD = a / det;

  // 计算目标包围盒
  const corners = [
    [-pivotX, -pivotY],
    [sw - pivotX, -pivotY],
    [-pivotX, sh - pivotY],
    [sw - pivotX, sh - pivotY],
  ];
  let minX = dw, maxX = -1, minY = dh, maxY = -1;
  for (const [lx, ly] of corners) {
    const gx = a * lx + b * ly + tx;
    const gy = c * lx + d * ly + ty;
    if (gx < minX) minX = gx;
    if (gx > maxX) maxX = gx;
    if (gy < minY) minY = gy;
    if (gy > maxY) maxY = gy;
  }

  const x0 = Math.max(0, Math.floor(minX));
  const x1 = Math.min(dw - 1, Math.ceil(maxX));
  const y0 = Math.max(0, Math.floor(minY));
  const y1 = Math.min(dh - 1, Math.ceil(maxY));

  for (let y = y0; y <= y1; y++) {
    const dy = y - ty;
    for (let x = x0; x <= x1; x++) {
      const dx = x - tx;
      const u = invA * dx + invB * dy + pivotX;
      const v = invC * dx + invD * dy + pivotY;
      if (u < 0 || v < 0 || u >= sw - 1 || v >= sh - 1) continue;

      const u0 = u | 0;
      const v0 = v | 0;
      const fu = u - u0;
      const fv = v - v0;

      const i00 = (v0 * sw + u0) * 4;
      const i10 = i00 + 4;
      const i01 = i00 + sw * 4;
      const i11 = i01 + 4;

      const w00 = (1 - fu) * (1 - fv);
      const w10 = fu * (1 - fv);
      const w01 = (1 - fu) * fv;
      const w11 = fu * fv;

      const sa = src[i00 + 3] * w00 + src[i10 + 3] * w10 + src[i01 + 3] * w01 + src[i11 + 3] * w11;
      if (sa < 1) continue;

      // Premultiplied bilinear sampling 避免透明边缘黑边
      const a00 = src[i00 + 3] * w00;
      const a10 = src[i10 + 3] * w10;
      const a01 = src[i01 + 3] * w01;
      const a11 = src[i11 + 3] * w11;
      const sr = (src[i00] * a00 + src[i10] * a10 + src[i01] * a01 + src[i11] * a11) / sa;
      const sg = (src[i00 + 1] * a00 + src[i10 + 1] * a10 + src[i01 + 1] * a01 + src[i11 + 1] * a11) / sa;
      const sb = (src[i00 + 2] * a00 + src[i10 + 2] * a10 + src[i01 + 2] * a01 + src[i11 + 2] * a11) / sa;

      const di = (y * dw + x) * 4;
      const srcA = sa / 255;
      const dstA = dst[di + 3] / 255;
      const outA = srcA + dstA * (1 - srcA);
      if (outA > 0) {
        dst[di] = Math.round((sr * srcA + dst[di] * dstA * (1 - srcA)) / outA);
        dst[di + 1] = Math.round((sg * srcA + dst[di + 1] * dstA * (1 - srcA)) / outA);
        dst[di + 2] = Math.round((sb * srcA + dst[di + 2] * dstA * (1 - srcA)) / outA);
        dst[di + 3] = Math.round(outA * 255);
      }
    }
  }
}

function renderFrame(sprites, logoW, logoH, step, elapsedSec, isIntro) {
  const frame = Buffer.alloc(CANVAS_W * CANVAS_H * 4); // 透明底，方便直接叠加在 Plymouth 纯黑屏上
  const originX = (CANVAS_W - logoW * LOGO_SCALE) / 2;
  const originY = (CANVAS_H - logoH * LOGO_SCALE) / 2;
  const isBurst = !isIntro && (step % PRESET.burstEvery === 0 || step % PRESET.burstEvery === 1);

  sprites.forEach((sp, i) => {
    let justPopped = false;
    if (isIntro) {
      const appearAt = sp.isDot ? 0.55 + (i % 4) * 0.08 : sp.orderIdx * 0.085;
      if (elapsedSec < appearAt) return;
      justPopped = elapsedSec - appearAt < 0.16;
    }

    const seedBase = step * 17.3 + i * 97.1;
    const r1 = hash(seedBase + 1);
    const r2 = hash(seedBase + 2);
    const r3 = hash(seedBase + 3);
    const r4 = hash(seedBase + 4);
    const r5 = hash(seedBase + 5);
    const r6 = hash(seedBase + 6);

    if (!justPopped && !isBurst && r5 < PRESET.blinkChance) {
      return;
    }

    let dx = 0, dy = 0, rot = 0, sx = 1, sy = 1, skx = 0;

    if (justPopped) {
      dx = (r1 - 0.5) * 28;
      dy = -26 - r2 * 22;
      rot = (r3 - 0.5) * 0.45;
      sx = 0.72 + r4 * 0.62;
      sy = 1.38 - (sx - 0.72) * 0.6;
      skx = (r1 - 0.5) * 0.25;
    } else if (sp.isDot) {
      dx = (r1 - 0.5) * PRESET.dotAmp * 2;
      dy = (r2 - 0.5) * PRESET.dotAmp * 2;
      const ds = 0.65 + r3 * 0.95;
      sx = ds;
      sy = ds;
    } else {
      const isBigHop = isBurst || r6 < 0.34;
      const mult = isBurst ? 1.35 : isBigHop ? 1.0 : 0.35;
      dx = (r1 - 0.5) * 2 * PRESET.jumpX * mult;
      dy = (r2 - 0.62) * 2 * PRESET.jumpY * mult;
      rot = ((r3 - 0.5) * 2 * PRESET.rotDeg * mult * Math.PI) / 180;
      skx = (r4 - 0.5) * 2 * PRESET.skew * mult;
      const sq = (r1 - 0.5) * 2 * PRESET.squash * mult;
      sx = 1 + sq;
      sy = 1 - sq * 0.85;
    }

    const isFlash = justPopped || isBurst || r6 > 1 - PRESET.flashChance;
    const showGhost = !sp.isDot && (justPopped || isBurst || r4 < PRESET.ghostChance);

    const drawX = originX + sp.cx * LOGO_SCALE;
    const drawY = originY + sp.cy * LOGO_SCALE;
    const pivotX = sp.cx - sp.minX;
    const pivotY = sp.cy - sp.minY;

    if (showGhost) {
      blitAffine(
        frame,
        CANVAS_W,
        CANVAS_H,
        sp.ghost,
        sp.w,
        sp.h,
        pivotX,
        pivotY,
        drawX + dx * LOGO_SCALE * 1.45 + (r2 - 0.5) * 14,
        drawY + dy * LOGO_SCALE * 1.45 + (r1 - 0.5) * 10,
        rot * 1.25,
        skx,
        sx * 1.05 * LOGO_SCALE,
        sy * 1.05 * LOGO_SCALE
      );
    }

    blitAffine(
      frame,
      CANVAS_W,
      CANVAS_H,
      isFlash ? sp.flash : sp.normal,
      sp.w,
      sp.h,
      pivotX,
      pivotY,
      drawX + dx * LOGO_SCALE,
      drawY + dy * LOGO_SCALE,
      rot,
      skx,
      sx * LOGO_SCALE,
      sy * LOGO_SCALE
    );
  });

  return frame;
}

function main() {
  const t0 = Date.now();
  const logo = decodePng(LOGO_PATH);
  const sprites = segmentLogo(logo);
  const letters = sprites.filter((s) => !s.isDot).length;
  const dots = sprites.filter((s) => s.isDot).length;
  console.log(`已解析 logo.png (${logo.w}x${logo.h})：${letters} 个字母 + ${dots} 颗墨点`);

  fs.mkdirSync(OUT_DIR, { recursive: true });
  let totalBytes = 0;

  for (let i = 0; i < INTRO_FRAMES; i++) {
    const rgba = renderFrame(sprites, logo.w, logo.h, i + 1, i / PRESET.fps, true);
    const png = encodePng(CANVAS_W, CANVAS_H, rgba);
    const outPath = path.join(OUT_DIR, `intro-${String(i).padStart(2, "0")}.png`);
    fs.writeFileSync(outPath, png);
    totalBytes += png.length;
  }

  for (let i = 0; i < LOOP_FRAMES; i++) {
    const step = INTRO_FRAMES + i + 1;
    const rgba = renderFrame(sprites, logo.w, logo.h, step, step / PRESET.fps, false);
    const png = encodePng(CANVAS_W, CANVAS_H, rgba);
    const outPath = path.join(OUT_DIR, `loop-${String(i).padStart(2, "0")}.png`);
    fs.writeFileSync(outPath, png);
    totalBytes += png.length;
  }

  const ms = Date.now() - t0;
  console.log(
    `已生成 ${INTRO_FRAMES} 张入场帧 + ${LOOP_FRAMES} 张循环帧 → ${path.relative(REPO_ROOT, OUT_DIR)}（总计 ${(totalBytes / 1024).toFixed(1)} KB，耗时 ${ms} ms）`
  );
}

main();
