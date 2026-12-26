// Uses the editor in a real browser: sign in, edit, create, upload, delete.
//
//     node admin.js path/to/jekyll-local [chromium|firefox|webkit]
//
// Needs Playwright. The program should have Sveltia CMS next to
// it, as in a release; without, it is loaded from the internet.
const playwright = require('playwright');
const { execFileSync, spawn } = require('child_process');
const assert = require('assert');
const fs = require('fs');
const os = require('os');
const path = require('path');

const dot = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');

async function until(what, check) {
  for (let i = 0; i < 50; i++) {
    const value = await check();
    if (value) return value;
    await new Promise((r) => setTimeout(r, 200));
  }
  throw new Error(`Timed out: ${what}`);
}

(async () => {
  const site = fs.mkdtempSync(path.join(os.tmpdir(), 'jekyll-local-test-'));
  fs.cpSync(path.join(__dirname, '../site'), site, { recursive: true });
  fs.appendFileSync(path.join(site, '_config.yml'), 'theme: minima\n');
  fs.writeFileSync(path.join(site, 'images/dot.png'), dot);
  execFileSync('git', ['init', '-q'], { cwd: site });
  const post = path.join(site, '_posts/2024-03-10-hello.md');
  fs.writeFileSync(post, '---\ntitle: Hello\nextra: kept\n---\n\nFirst *text*\n');

  // Started from inside the site, like the start scripts do.
  const server = spawn(path.resolve(process.argv[2]), ['--no-open', '--port', '4310'], { cwd: site });
  let log = '';
  server.stdout.on('data', (d) => (log += d));
  server.stderr.on('data', (d) => (log += d));
  // With a profile on disk, like a normal window. Without one, WebKit acts as in
  // a private window, where the CMS cannot keep its thumbnails.
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'jekyll-local-profile-'));
  const context = await playwright[process.argv[3] || 'chromium'].launchPersistentContext(profile, { viewport: { width: 1200, height: 800 } });
  let page;
  const errors = [];
  try {
    const address = (await until('server start', () => log.match(/Editor: +(\S+)/)))[1];
    const home = new URL('..', address).href;
    context.setDefaultTimeout(10000);
    const preview = await context.newPage();
    await preview.goto(home);
    page = await context.newPage();
    page.on('pageerror', (e) => errors.push(String(e)));
    // TEMPORARY: when WebKit complains, compared to when pages are left.
    const started = Date.now();
    const events = [];
    const note = (what) => events.push(`${Date.now() - started} ms ${what}`);
    page.on('pageerror', (e) => note(e));
    page.on('request', (q) => q.isNavigationRequest() && note(`leaves for ${q.url()}`));
    process.on('exit', () => console.log(events.join('\n')));

    // Tabs in the background do not refresh.
    const shown = async () => {
      await preview.bringToFront();
      return preview.innerText('body').catch(() => '');
    };

    await page.goto(address);
    await page.getByRole('button', { name: /Local Repository/ }).click();
    await page.getByRole('row', { name: 'Hello' }).click();
    await page.getByRole('textbox', { name: 'Title' }).first().fill('Hello again');
    await page.getByRole('button', { name: 'Save' }).first().click();
    const text = await until('edit', () => /title: Hello again/.test(fs.readFileSync(post, 'utf8')) && fs.readFileSync(post, 'utf8'));
    assert.match(text, /extra: kept/);
    assert.match(text, /First \*text\*/);
    // An empty date would stop GitHub Pages.
    assert.doesNotMatch(text, /date:/);
    await until('preview', async () => (await shown()).includes('Hello again'));

    // The sign-in is remembered.
    await page.bringToFront();
    await page.goto(address);
    await page.getByRole('row', { name: 'Hello again' }).waitFor();
    await page.waitForLoadState('networkidle');
    await page.reload();
    await page.getByRole('row', { name: 'Hello again' }).waitFor();

    await page.bringToFront();
    await page.goto(`${address}#/collections/posts/new`);
    await page.getByRole('textbox', { name: 'Title' }).first().fill('Brand new');
    await page.locator('[contenteditable=true]').last().click();
    await page.keyboard.type('Text');
    await page.waitForTimeout(500);
    await page.getByRole('button', { name: 'Save' }).first().click();
    const posts = () => fs.readdirSync(path.join(site, '_posts'));
    const created = await until('new post', () => posts().find((f) => f.endsWith('-brand-new.md')));
    await until('new post in preview', async () => (await shown()).includes('Brand new'));

    // What stops GitHub Pages has to be hard to miss.
    const broken = path.join(site, '_posts/2024-03-11-broken.md');
    fs.writeFileSync(broken, "---\ntitle: Broken\ndate: ''\n---\n");
    await until('error banner', async () => (await shown()).includes('the date is empty'));
    fs.rmSync(broken);
    await until('error banner gone', async () => !/^$|the date is empty/.test(await shown()));

    await page.bringToFront();
    await page.goto(`${address}#/collections/posts`);
    await page.getByRole('row', { name: 'Brand new' }).getByRole('checkbox').click();
    await page.getByRole('button', { name: 'Delete' }).first().click();
    await page.locator('[role=dialog], [role=alertdialog]').getByRole('button', { name: 'Delete' }).click();
    await until('delete', () => !posts().includes(created));

    await page.bringToFront();
    await page.goto(`${address}#/assets`);
    await page.locator('input[type=file]').first().setInputFiles({ name: 'up.png', mimeType: 'image/png', buffer: dot });
    await page.getByText('Upload New Assets').waitFor();
    await page.getByRole('button', { name: 'Upload' }).last().click();
    const image = path.join(site, 'images/up.png');
    await until('upload', () => fs.existsSync(image) && fs.readFileSync(image).equals(dot));

    // Every image has to be visible, the new one included.
    const images = () => page.evaluate(() => [...document.querySelectorAll('[role=grid] img, [role=listbox] img, main img')].map((i) => i.complete && i.naturalWidth > 0));
    await until('thumbnails', async () => (await images()).length >= 2 && (await images()).every(Boolean));

    // Other pages in the browser must not get at the files.
    const stranger = await fetch(`${new URL(address).origin}/_local/fs/read?path=_config.yml`, { method: 'POST' });
    assert.equal(stranger.status, 403);
    assert.deepEqual(errors, []);
    note('reads files and leaves on purpose');
    await page.evaluate(() => {
      const blob = new Blob([new Uint8Array(5e7)]);
      for (let i = 0; i < 5; i++) blob.arrayBuffer().catch(() => {});
    });
    await page.reload();
    await page.waitForTimeout(1000);
    console.log('ok: sign in, edit, create, delete, upload');
  } catch (e) {
    console.error(log);
    console.error({ errors });
    if (page) await page.screenshot({ path: 'admin-failure.png' });
    throw e;
  } finally {
    await context.close();
    // Windows keeps the folder until the program has ended.
    const ended = new Promise((r) => server.once('exit', r));
    if (server.exitCode === null && server.kill()) await ended;
    fs.rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
    fs.rmSync(site, { recursive: true, force: true, maxRetries: 5 });
  }
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
