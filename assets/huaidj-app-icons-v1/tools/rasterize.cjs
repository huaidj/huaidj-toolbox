'use strict';
// Rasterize composed app-icon SVGs at exact pixel sizes with the Chromium that
// ships for this work stream (ms-playwright). Canvas rasterization draws the
// vector at the requested size, so 16/20/24/32/48/64/128/256 frames are each
// rendered natively — no downscaling of a large raster.
//
// Usage: node rasterize.cjs <jobs.json>
//   jobs.json: {"module": "<playwright module path>", "jobs": [
//     {"svg": "path/to/composed.svg", "out": "path/to/out.png", "size": 256}, ...]}
const fs = require('node:fs');
const path = require('node:path');

const jobFile = process.argv[2];
if (!jobFile) {
  console.error('usage: node rasterize.cjs <jobs.json>');
  process.exit(2);
}
const spec = JSON.parse(fs.readFileSync(jobFile, 'utf8'));
const { chromium } = require(spec.module || 'playwright');

(async () => {
  const executablePath = spec.executable || process.env.HUAIDJ_PLAYWRIGHT_CHROMIUM_EXE;
  const browser = await chromium.launch(
    executablePath ? { headless: true, executablePath } : { headless: true });
  const page = await browser.newPage();
  await page.setContent('<!doctype html><meta charset="utf-8"><title>rasterizer</title>');
  let done = 0;
  for (const job of spec.jobs) {
    const svg = fs.readFileSync(job.svg, 'utf8');
    const data = await page.evaluate(async ({ svg, size }) => {
      const image = new Image();
      const url = 'data:image/svg+xml;base64,' +
        btoa(unescape(encodeURIComponent(svg)));
      image.src = url;
      await new Promise((resolve, reject) => {
        image.onload = resolve;
        image.onerror = () => reject(new Error('svg decode failed'));
      });
      const canvas = document.createElement('canvas');
      canvas.width = size;
      canvas.height = size;
      const ctx = canvas.getContext('2d');
      ctx.clearRect(0, 0, size, size);
      ctx.drawImage(image, 0, 0, size, size);
      return canvas.toDataURL('image/png');
    }, { svg, size: job.size });
    const prefix = 'data:image/png;base64,';
    if (!data.startsWith(prefix)) throw new Error('unexpected canvas output for ' + job.out);
    fs.mkdirSync(path.dirname(job.out), { recursive: true });
    fs.writeFileSync(job.out, Buffer.from(data.slice(prefix.length), 'base64'));
    done += 1;
  }
  await browser.close();
  console.log(JSON.stringify({ rasterized: done }));
})().catch((error) => {
  console.error(String(error && error.stack || error));
  process.exit(1);
});
