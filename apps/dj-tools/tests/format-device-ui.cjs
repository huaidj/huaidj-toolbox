'use strict';
// Run the actual shipped HTML/JS with a mocked, read-only native IPC boundary.
// This proves interactions and request parameters, not native WebView2 UAT.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require(process.env.MIXTAPE_PLAYWRIGHT_MODULE || 'playwright');
const ui = path.resolve(__dirname, '../ui');
const boot = { title: 'Mixtape 音频准备', tasks: [
  { id: 'convert', label: '转换音乐' }, { id: 'cover', label: '补全封面' },
  { id: 'localcheck', label: '检查音质' }
] };
const html = fs.readFileSync(path.join(ui, 'index.html'), 'utf8')
  .replace('__STYLE__', fs.readFileSync(path.join(ui, 'style.css'), 'utf8'))
  .replace('__BOOT__', JSON.stringify(boot) + ';window.requests=[];window.ipc={postMessage:s=>window.requests.push(JSON.parse(s))}')
  .replace('__SCRIPT__', fs.readFileSync(path.join(ui, 'app.js'), 'utf8'));
const files = [{ key: 0, path: 'F:/test/music.flac', name: 'Music', format_hint: 'FLAC' }];
const view = { files, output: 'F:/test/output', library: null, report: null };
const results = [];
let browser;
let runnerError = null;
async function fresh() {
  const page = await browser.newPage({ viewport: { width: 1280, height: 820 } });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.route('**/*', route => route.abort());
  await page.setContent(html);
  let sequence = 0;
  page.deliver = async (data = view) => page.evaluate(event => window.mixtape.receive(event),
    { kind: 'result', sequence: ++sequence, view: data });
  await page.deliver();
  page.errors = errors;
  return page;
}
async function settings(page) {
  return page.evaluate(() => ({ preset: document.querySelector('#preset').value,
    device: document.querySelector('#device').value, rate: document.querySelector('#sample-rate').value,
    disabled: document.querySelector('#preset').disabled,
    recommendationHidden: document.querySelector('#device-format-option').hidden }));
}
async function test(name, work) {
  const page = await fresh();
  try { await work(page); assert.deepEqual(page.errors, []); results.push({ name, status: 'PASS' }); }
  catch (e) { results.push({ name, status: 'FAIL', error: e.stack }); throw e; }
  finally { await page.close(); }
}
(async () => {
  browser = await chromium.launch({ headless: true, executablePath: process.env.MIXTAPE_BROWSER_EXECUTABLE || chromium.executablePath() });
  await test('Format can be selected directly, including from device recommendation', async page => {
    assert.equal(await page.locator('#device option').first().textContent(), '不指定设备');
    for (const preset of ['Wav24', 'Flac', 'Original', 'Opus']) {
      await page.selectOption('#device', 'XdjRx2');
      assert.deepEqual(await settings(page), { preset: 'DeviceRecommended', device: 'XdjRx2', rate: '', disabled: false, recommendationHidden: false });
      await page.selectOption('#preset', preset);
      assert.deepEqual(await settings(page), { preset, device: '', rate: preset === 'Opus' ? '48000' : '', disabled: false, recommendationHidden: true });
      await page.click('#primary');
      assert.deepEqual(await page.evaluate(() => window.requests.at(-1)), {
        action: 'convert', selected: [0], preset, device: null, sample_rate: preset === 'Opus' ? 48000 : null
      });
      await page.deliver();
    }
  });
  await test('Device recommendation keeps the backend typed contract', async page => {
    await page.selectOption('#device', 'XdjRx2');
    await page.click('#primary');
    assert.deepEqual(await page.evaluate(() => window.requests.at(-1)), {
      action: 'convert', selected: [0], preset: 'Original', device: 'XdjRx2', sample_rate: null
    });
    assert.equal((await settings(page)).disabled, true);
  });
  await test('Removing or switching devices preserves the last manual format and rate', async page => {
    await page.selectOption('#preset', 'Wav24');
    await page.locator('#format-help').evaluate(e => { e.open = true; });
    await page.selectOption('#sample-rate', '48000');
    await page.selectOption('#device', 'Cdj2000');
    await page.selectOption('#device', 'XdjRx2');
    await page.selectOption('#device', '');
    assert.deepEqual(await settings(page), { preset: 'Wav24', device: '', rate: '48000', disabled: false, recommendationHidden: true });
    await page.selectOption('#device', 'Cdj2000');
    await page.selectOption('#preset', 'Flac');
    assert.equal((await settings(page)).rate, '48000');
    await page.selectOption('#preset', 'Original');
    assert.equal((await settings(page)).rate, '');
  });
  await test('Route changes do not reset conversion settings or expose a false Original label', async page => {
    await page.selectOption('#device', 'XdjRx2');
    await page.click('#task-cover');
    await page.click('#task-convert');
    assert.equal((await settings(page)).preset, 'DeviceRecommended');
    assert.equal((await settings(page)).disabled, false);
  });
  await test('Restored unfinished tasks keep the recorded device request frozen', async page => {
    const entry = { id: 'saved-test', label: 'Saved', state: 'available' };
    await page.deliver({ ...view, recent: { entries: [entry] } });
    await page.click('#records');
    await page.deliver({ ...view, recent: { entries: [entry] } });
    await page.locator('#recent-items button').click();
    await page.deliver({ ...view, reopened_task: 'saved-test', report: {
      adapter_task: 'convert', conversion_preset: 'Original', conversion_options: { device: 'XdjRx2', sample_rate: null },
      recent_opened: { continuation: 'convert_incomplete' }, conversion_items: [{ source: { path: files[0].path }, state: 'failed' }],
      conversion_remaining: 1, conversion_summary: { success: 0 }
    } });
    assert.deepEqual(await settings(page), { preset: 'DeviceRecommended', device: 'XdjRx2', rate: '', disabled: true, recommendationHidden: false });
    await page.click('#continue-recent');
    assert.deepEqual(await page.evaluate(() => window.requests.at(-1)), { action: 'continue_recent' });
  });
  await test('No automatic conversion or scan occurs during selection changes', async page => {
    await page.selectOption('#device', 'XdjRx2');
    await page.selectOption('#preset', 'Flac');
    await page.selectOption('#device', '');
    assert.deepEqual(await page.evaluate(() => window.requests), []);
  });
})().catch(e => { runnerError = e.message; process.exitCode = 1; console.error(e.message); }).finally(async () => {
  if (browser) await browser.close();
  const receipt = { schema: 'mixtape.frontend-format-device-regression.v1', tests: results,
    passed: results.filter(r => r.status === 'PASS').length, failed: results.filter(r => r.status === 'FAIL').length,
    runner_error: runnerError, status: runnerError ? 'FAIL' : 'PASS',
    native_gui: 'NOT_RUN', original_audio_write: false, database_write: false };
  if (process.argv[2]) fs.writeFileSync(process.argv[2], JSON.stringify(receipt, null, 2) + '\n', { flag: 'wx' });
  console.log(JSON.stringify(receipt));
});
