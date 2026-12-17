#!/usr/bin/env node
import { createRequire } from 'node:module';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import process from 'node:process';
import { pathToFileURL } from 'node:url';

const PRESETS = {
  desktop: { width: 1440, height: 900 },
  tablet: { width: 820, height: 1180 },
  mobile: { width: 390, height: 844 },
};
const MAX_DIAG = 20;
const MAX_FAILURES = 10;

const USAGE = `Usage:
  node frontend-debug.mjs shot <url> [--viewport desktop,mobile,1280x720] [--out DIR] [--theme light|dark] [--selector CSS] [--wait CSS] [--full-page] [--timeout MS] [--json]
  node frontend-debug.mjs flow <url> <flow.js> [--out DIR] [--viewport NAME] [--theme light|dark] [--wait CSS] [--full-page] [--timeout MS] [--json]
  node frontend-debug.mjs report <playwright-report.json> [--json]`;

function usage() {
  console.log(USAGE);
}

function fail(message) {
  console.error(`frontend-debug: ${message}`);
  console.error(USAGE);
  process.exit(2);
}

function parseArgs(tokens) {
  const opts = {
    out: '.frontend-debug',
    viewports: ['desktop'],
    theme: 'light',
    timeout: 30000,
    fullPage: false,
    json: false,
  };
  const positional = [];
  for (let i = 0; i < tokens.length; i += 1) {
    const token = tokens[i];
    if (!token.startsWith('--')) {
      positional.push(token);
      continue;
    }
    const eq = token.indexOf('=');
    const flag = eq >= 0 ? token.slice(2, eq) : token.slice(2);
    const inline = eq >= 0 ? token.slice(eq + 1) : undefined;
    const take = () => {
      if (inline !== undefined) return inline;
      if (i + 1 >= tokens.length) fail(`missing value for --${flag}`);
      i += 1;
      return tokens[i];
    };
    switch (flag) {
      case 'out':
        opts.out = take();
        break;
      case 'viewport':
        opts.viewports = take().split(',').map((v) => v.trim()).filter(Boolean);
        break;
      case 'theme':
        opts.theme = take();
        break;
      case 'selector':
        opts.selector = take();
        break;
      case 'wait':
        opts.wait = take();
        break;
      case 'timeout':
        opts.timeout = Number(take());
        break;
      case 'full-page':
        opts.fullPage = true;
        break;
      case 'json':
        opts.json = true;
        break;
      case 'help':
        usage();
        process.exit(0);
        break;
      default:
        fail(`unknown option --${flag}`);
    }
  }
  if (!Number.isFinite(opts.timeout) || opts.timeout <= 0) fail('--timeout must be a positive number');
  if (opts.theme !== 'light' && opts.theme !== 'dark') fail('--theme must be light or dark');
  return { opts, positional };
}

function parseViewport(spec) {
  const preset = PRESETS[spec];
  if (preset) return { label: spec, ...preset };
  const match = /^(\d+)x(\d+)$/.exec(spec);
  if (!match) fail(`invalid viewport "${spec}" (use desktop, tablet, mobile, or WIDTHxHEIGHT)`);
  const width = Number(match[1]);
  const height = Number(match[2]);
  if (width <= 0 || height <= 0) fail(`invalid viewport "${spec}"`);
  return { label: `${width}x${height}`, width, height };
}

function toUrl(value) {
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(value)) return value;
  return pathToFileURL(path.resolve(value)).href;
}

function clean(text, limit = 500) {
  const value = String(text ?? '').replace(/\s+/g, ' ').trim();
  return value.length > limit ? `${value.slice(0, limit)}...` : value;
}

function rel(file) {
  return path.relative(process.cwd(), file) || file;
}

function formatBytes(bytes) {
  return bytes >= 1024 ? `${(bytes / 1024).toFixed(1)} KB` : `${bytes} B`;
}

async function createRunDir(out, command) {
  const stamp = new Date().toISOString().replace(/[-:]/g, '').slice(0, 15);
  const suffix = Math.random().toString(36).slice(2, 6);
  const dir = path.join(path.resolve(process.cwd(), out), `${stamp}-${command}-${suffix}`);
  await mkdir(dir, { recursive: true });
  return dir;
}

async function loadChromium() {
  const requireFromProject = createRequire(path.join(process.cwd(), 'package.json'));
  for (const name of ['playwright', '@playwright/test']) {
    try {
      const resolved = requireFromProject.resolve(name);
      const mod = await import(pathToFileURL(resolved).href);
      const chromium = mod.chromium ?? mod.default?.chromium;
      if (chromium) return chromium;
    } catch {
      // Try the next package name.
    }
  }
  throw new Error(
    'Playwright is not installed in this project. Install playwright or @playwright/test in the project, or use "npx playwright" directly. This script never installs packages.',
  );
}

async function launchBrowser(chromium) {
  try {
    return await chromium.launch({ headless: true });
  } catch (error) {
    const message = String(error?.message ?? error);
    if (/Executable doesn't exist|browserType\.launch/i.test(message)) {
      throw new Error(`${message}\nRun "npx playwright install chromium" with the project package manager to install the browser.`);
    }
    throw error;
  }
}

function attachDiagnostics(page) {
  const diag = { console: [], pageErrors: [], requestFailures: [], httpErrors: [], trimmed: 0 };
  const seen = new Set();
  const add = (kind, key, value) => {
    const dedupeKey = `${kind}\0${key}`;
    if (seen.has(dedupeKey)) return;
    seen.add(dedupeKey);
    if (diag[kind].length >= MAX_DIAG) {
      diag.trimmed += 1;
      return;
    }
    diag[kind].push(value);
  };

  page.on('console', (msg) => {
    const type = msg.type();
    if (type !== 'error' && type !== 'warning') return;
    const text = clean(msg.text());
    add('console', `${type}:${text}`, { type, text });
  });
  page.on('pageerror', (error) => {
    const text = clean(error?.message ?? error);
    add('pageErrors', text, { text });
  });
  page.on('requestfailed', (request) => {
    const text = request.failure()?.errorText ?? 'request failed';
    add('requestFailures', `${request.method()} ${request.url()} ${text}`, {
      method: request.method(),
      url: request.url(),
      error: text,
    });
  });
  page.on('response', (response) => {
    if (response.status() < 400) return;
    add('httpErrors', `${response.status()} ${response.url()}`, {
      status: response.status(),
      method: response.request().method(),
      url: response.url(),
    });
  });
  return diag;
}

function diagnosticsText(diag) {
  const total =
    diag.console.length + diag.pageErrors.length + diag.requestFailures.length + diag.httpErrors.length;
  if (total === 0) return 'clean';
  const parts = [
    `${diag.console.length} console`,
    `${diag.pageErrors.length} page error`,
    `${diag.requestFailures.length} request failure`,
    `${diag.httpErrors.length} HTTP >=400`,
  ];
  if (diag.trimmed > 0) parts.push(`${diag.trimmed} trimmed`);
  return parts.join(', ');
}

function printDiagnostics(diag, prefix = '  ') {
  const lines = [];
  for (const item of diag.console.slice(0, 3)) lines.push(`console ${item.type}: ${item.text}`);
  for (const item of diag.pageErrors.slice(0, 3)) lines.push(`page error: ${item.text}`);
  for (const item of diag.requestFailures.slice(0, 3)) {
    lines.push(`request failed: ${item.method} ${item.url} (${item.error})`);
  }
  for (const item of diag.httpErrors.slice(0, 3)) {
    lines.push(`HTTP ${item.status}: ${item.method} ${item.url}`);
  }
  for (const line of lines) console.log(`${prefix}${line}`);
}

async function openPage(context, url, opts) {
  const page = await context.newPage();
  const diagnostics = attachDiagnostics(page);
  await page.goto(toUrl(url), { waitUntil: 'load', timeout: opts.timeout });
  if (opts.wait) await page.waitForSelector(opts.wait, { state: 'visible', timeout: opts.timeout });
  if (opts.selector) await page.waitForSelector(opts.selector, { state: 'visible', timeout: opts.timeout });
  await page.evaluate(async () => {
    if (document.fonts?.ready) await document.fonts.ready;
  });
  await page.waitForTimeout(250);
  return { page, diagnostics };
}

async function pngInfo(file) {
  const bytes = await readFile(file);
  let width = null;
  let height = null;
  if (bytes.length >= 24 && bytes.readUInt32BE(0) === 0x89504e47) {
    width = bytes.readUInt32BE(16);
    height = bytes.readUInt32BE(20);
  }
  return { width, height, bytes: bytes.length };
}

async function capture(page, file, options) {
  const common = { path: file, animations: 'disabled', caret: 'hide', timeout: options.timeout };
  if (options.selector) {
    await page.locator(options.selector).first().screenshot(common);
  } else {
    await page.screenshot({ ...common, fullPage: Boolean(options.fullPage) });
  }
  return pngInfo(file);
}

async function writeManifest(outDir, result) {
  const manifest = path.join(outDir, 'manifest.json');
  await writeFile(manifest, `${JSON.stringify(result, null, 2)}\n`, 'utf8');
  return manifest;
}

async function runShot(tokens) {
  const { opts, positional } = parseArgs(tokens);
  const inputUrl = positional[0];
  if (!inputUrl) fail('shot requires a URL');
  if (positional.length > 1) fail('shot accepts one URL');
  if (!opts.viewports.length) fail('at least one viewport is required');
  const viewports = opts.viewports.map(parseViewport);
  const outDir = await createRunDir(opts.out, 'shot');
  const started = Date.now();
  const chromium = await loadChromium();
  const browser = await launchBrowser(chromium);
  const result = {
    schemaVersion: 1,
    ok: true,
    command: 'shot',
    url: toUrl(inputUrl),
    outDir,
    artifacts: [],
    pages: [],
    durationMs: 0,
  };

  try {
    for (const viewport of viewports) {
      const context = await browser.newContext({
        viewport: { width: viewport.width, height: viewport.height },
        colorScheme: opts.theme,
        deviceScaleFactor: 1,
      });
      try {
        const { page, diagnostics } = await openPage(context, inputUrl, opts);
        const file = path.join(outDir, `${viewport.label}.png`);
        const info = await capture(page, file, {
          selector: opts.selector,
          fullPage: opts.fullPage,
          timeout: opts.timeout,
        });
        result.artifacts.push({
          kind: 'screenshot',
          label: viewport.label,
          path: file,
          bytes: info.bytes,
          width: info.width,
          height: info.height,
        });
        result.pages.push({ viewport, diagnostics });
      } finally {
        await context.close().catch(() => {});
      }
    }
  } finally {
    await browser.close().catch(() => {});
  }

  result.durationMs = Date.now() - started;
  const manifest = await writeManifest(outDir, result);
  if (opts.json) {
    console.log(JSON.stringify(result, null, 2));
    return;
  }
  console.log(`captured ${result.artifacts.length} screenshot(s): ${rel(outDir)}`);
  for (let i = 0; i < result.artifacts.length; i += 1) {
    const art = result.artifacts[i];
    const diag = result.pages[i].diagnostics;
    console.log(
      `- ${art.label} ${art.width ?? '?'}x${art.height ?? '?'} ${formatBytes(art.bytes)} -> ${rel(art.path)}`,
    );
    console.log(`  diagnostics: ${diagnosticsText(diag)}`);
    printDiagnostics(diag);
  }
  console.log(`manifest: ${rel(manifest)}`);
}

async function runFlow(tokens) {
  const { opts, positional } = parseArgs(tokens);
  const [inputUrl, flowFile] = positional;
  if (!inputUrl || !flowFile) fail('flow requires a URL and a flow file');
  if (positional.length > 2) fail('flow accepts one URL and one flow file');
  if (opts.viewports.length !== 1) fail('flow accepts one viewport; use shot for multiple viewports');
  const viewport = parseViewport(opts.viewports[0]);
  const outDir = await createRunDir(opts.out, 'flow');
  const started = Date.now();
  const chromium = await loadChromium();
  const browser = await launchBrowser(chromium);
  const context = await browser.newContext({
    viewport: { width: viewport.width, height: viewport.height },
    colorScheme: opts.theme,
    deviceScaleFactor: 1,
  });
  const result = {
    schemaVersion: 1,
    ok: true,
    command: 'flow',
    url: toUrl(inputUrl),
    flow: path.resolve(flowFile),
    outDir,
    artifacts: [],
    value: null,
    diagnostics: null,
    durationMs: 0,
  };

  try {
    const { page, diagnostics } = await openPage(context, inputUrl, opts);
    let captures = 0;
    const shot = async (name, shotOptions = {}) => {
      captures += 1;
      const safeName = String(name || 'shot').replace(/[^a-zA-Z0-9_-]+/g, '-').slice(0, 60);
      const file = path.join(outDir, `${String(captures).padStart(2, '0')}-${safeName}.png`);
      if (shotOptions.selector) {
        await page.waitForSelector(shotOptions.selector, { state: 'visible', timeout: opts.timeout });
      }
      const info = await capture(page, file, {
        selector: shotOptions.selector,
        fullPage: shotOptions.fullPage ?? opts.fullPage,
        timeout: opts.timeout,
      });
      const artifact = {
        kind: 'screenshot',
        label: safeName,
        path: file,
        bytes: info.bytes,
        width: info.width,
        height: info.height,
      };
      result.artifacts.push(artifact);
      return artifact;
    };

    const mod = await import(pathToFileURL(path.resolve(flowFile)).href);
    const run = mod.default ?? mod.run;
    if (typeof run !== 'function') throw new Error('flow file must export default async function or named "run"');
    const value = await run({ page, context, browser, shot, diagnostics, url: result.url, outDir });
    try {
      result.value = value === undefined ? null : JSON.parse(JSON.stringify(value));
    } catch {
      result.value = String(value);
    }
    result.diagnostics = diagnostics;
  } finally {
    await context.close().catch(() => {});
    await browser.close().catch(() => {});
  }

  result.durationMs = Date.now() - started;
  const manifest = await writeManifest(outDir, result);
  if (opts.json) {
    console.log(JSON.stringify(result, null, 2));
    return;
  }
  console.log(`flow ok in ${result.durationMs} ms: ${rel(result.flow)}`);
  console.log(`diagnostics: ${diagnosticsText(result.diagnostics)}`);
  printDiagnostics(result.diagnostics);
  for (const art of result.artifacts) {
    console.log(`- ${art.label} ${art.width ?? '?'}x${art.height ?? '?'} -> ${rel(art.path)}`);
  }
  if (result.value !== null) {
    const text = clean(JSON.stringify(result.value), 1000);
    console.log(`result: ${text}`);
  }
  console.log(`manifest: ${rel(manifest)}`);
}

function isFailure(status) {
  return status === 'failed' || status === 'timedOut' || status === 'interrupted';
}

function firstLine(text) {
  return clean(String(text ?? '').split('\n').find((line) => line.trim()) ?? '', 300);
}

function summarizeReport(report) {
  const tests = [];
  const walk = (suite, parents) => {
    const titles = [...parents, suite.title].filter(Boolean);
    for (const spec of suite.specs ?? []) {
      const name = [...titles, spec.title].filter(Boolean).join(' > ');
      for (const test of spec.tests ?? []) {
        const results = test.results ?? [];
        const last = results[results.length - 1];
        if (!last) continue;
        const failed = isFailure(last.status);
        const failedBefore = results.slice(0, -1).some((item) => isFailure(item.status));
        const attachments = results.flatMap((item) =>
          (item.attachments ?? [])
            .filter((attachment) => attachment.path)
            .map((attachment) => ({
              name: attachment.name,
              path: attachment.path,
              contentType: attachment.contentType ?? null,
            })),
        );
        tests.push({
          name,
          file: spec.file ?? suite.file ?? null,
          project: test.projectName ?? null,
          status: last.status,
          failed,
          flaky: !failed && failedBefore,
          retries: Math.max(0, results.length - 1),
          error: firstLine(last.error?.message ?? last.error?.value ?? ''),
          attachments,
        });
      }
    }
    for (const child of suite.suites ?? []) walk(child, titles);
  };
  for (const suite of report.suites ?? []) walk(suite, []);

  const failures = tests.filter((test) => test.failed);
  const flaky = tests.filter((test) => test.flaky);
  const skipped = tests.filter((test) => test.status === 'skipped' || test.status === 'pending');
  const passed = tests.filter((test) => !test.failed && !test.flaky && test.status === 'passed');
  const stats = report.stats ?? {};
  return {
    summary: {
      total: tests.length || Number(stats.expected ?? 0) + Number(stats.unexpected ?? 0) + Number(stats.skipped ?? 0) + Number(stats.flaky ?? 0),
      passed: passed.length,
      failed: failures.length,
      flaky: flaky.length,
      skipped: skipped.length,
      expected: stats.expected ?? null,
      unexpected: stats.unexpected ?? null,
    },
    failures,
    flaky,
  };
}

async function runReport(tokens) {
  const { opts, positional } = parseArgs(tokens);
  const input = positional[0];
  if (!input) fail('report requires a Playwright JSON report path');
  const file = path.resolve(input);
  const text = await readFile(file, 'utf8');
  let report;
  try {
    report = JSON.parse(text);
  } catch (error) {
    const tail = text.split('\n').slice(-40).join('\n');
    if (opts.json) {
      console.log(JSON.stringify({ schemaVersion: 1, ok: false, command: 'report', degraded: true, source: file, error: String(error?.message ?? error), rawTail: tail }, null, 2));
    } else {
      console.log(`report: could not parse JSON (${error?.message ?? error})`);
      console.log(`raw tail of ${rel(file)}:`);
      console.log(tail);
    }
    return;
  }

  const summary = summarizeReport(report);
  const result = {
    schemaVersion: 1,
    ok: true,
    command: 'report',
    source: file,
    ...summary,
    failures: summary.failures.slice(0, MAX_FAILURES),
    failuresOmitted: Math.max(0, summary.failures.length - MAX_FAILURES),
  };
  if (opts.json) {
    console.log(JSON.stringify(result, null, 2));
    return;
  }
  const s = result.summary;
  console.log(
    `report: total ${s.total} | passed ${s.passed} | failed ${s.failed} | flaky ${s.flaky} | skipped ${s.skipped}`,
  );
  if (result.flaky.length) console.log(`flaky: ${result.flaky.length}`);
  if (!result.failures.length) {
    console.log('no failed tests');
    return;
  }
  console.log('failures:');
  for (const test of result.failures) {
    const project = test.project ? ` [${test.project}]` : '';
    console.log(`- ${test.name}${project} (${test.status}, retries ${test.retries})`);
    if (test.error) console.log(`  error: ${test.error}`);
    for (const attachment of test.attachments) {
      console.log(`  attachment: ${attachment.name} -> ${rel(attachment.path)}`);
    }
  }
  if (result.failuresOmitted > 0) console.log(`... ${result.failuresOmitted} more failure(s)`);
}

async function main() {
  const tokens = process.argv.slice(2);
  const command = tokens.shift();
  if (!command || command === '--help' || command === '-h') {
    usage();
    process.exitCode = command ? 0 : 2;
    return;
  }
  if (command === 'shot') await runShot(tokens);
  else if (command === 'flow') await runFlow(tokens);
  else if (command === 'report') await runReport(tokens);
  else fail(`unknown command "${command}"`);
}

main().catch((error) => {
  console.error(`frontend-debug: ${String(error?.message ?? error)}`);
  process.exitCode = 1;
});
