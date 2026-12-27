// Renders the SVG icons to PNG with headless Chromium (Playwright).
// usage: node render_icons.js <folder with jobs.json>
const { chromium } = require("playwright");
const fs = require("fs");
const path = require("path");

(async () => {
  const dir = process.argv[2];
  const jobs = JSON.parse(fs.readFileSync(path.join(dir, "jobs.json"), "utf8"));
  const browser = await chromium.launch();
  const page = await browser.newPage();
  for (const { name, size, svg } of jobs) {
    await page.setViewportSize({ width: size, height: size });
    await page.setContent(`<style>*{margin:0}svg{display:block;width:${size}px;height:${size}px}</style>${svg}`);
    await page.screenshot({ path: path.join(dir, `${name}.png`), omitBackground: true });
  }
  await browser.close();
})();
