---
name: "frontend-debugging"
description: "Captures frontend pages with console and network diagnostics, runs small browser flows, and summarizes Playwright test reports. Use when debugging UI rendering, layout, interaction, or failed browser tests."
---

# Frontend Debugging

Use the small Playwright wrapper in `scripts/frontend-debug.mjs` to shorten the
render-check-fix loop for a frontend app. It returns a screenshot and runtime
diagnostics from the same browser session, and it summarizes Playwright test
reports.

Use direct `npx playwright` commands for a plain screenshot, PDF, codegen, or
trace viewing. Use this wrapper only when you need page diagnostics, multiple
viewports, a small interaction flow, or a compact test-failure summary.

## Workflow

1. Identify the page URL. If the dev server is not running, start the project's
   own dev command in the background, wait until the URL responds, and stop the
   server when debugging is finished. Do not guess ports or install dependencies.
2. Run `shot` against the URL. Read console errors, page errors, failed requests,
   and 4xx/5xx responses before inspecting the screenshot. Diagnose runtime
   errors before visual details.
3. Open the screenshot paths from the output. Fix the source, then rerun the
   same command to confirm both rendering and diagnostics improved.
4. For interactions such as clicking, filling, tabs, or modals, write a temporary
   flow file and run `flow`. Do not add flags to the wrapper for one-off actions.
5. For failing Playwright tests, run tests with the JSON reporter, then use
   `report` on the JSON file. Read the failed tests, first error line, and
   attached screenshot, video, or trace paths.

## Commands

Run from the project root; Playwright is resolved from the project.

```bash
node .trae/skills/frontend-debugging/scripts/frontend-debug.mjs shot http://localhost:5173 --viewport desktop,mobile
node .trae/skills/frontend-debugging/scripts/frontend-debug.mjs shot http://localhost:5173 --selector "#app" --theme dark
node .trae/skills/frontend-debugging/scripts/frontend-debug.mjs flow http://localhost:5173 ./flow.mjs
node .trae/skills/frontend-debugging/scripts/frontend-debug.mjs report ./playwright-report.json
```

Flow files are small ESM modules that receive the open page and a screenshot
helper:

```js
export default async function ({ page, shot }) {
  await page.getByRole('button', { name: 'Settings' }).click();
  await shot('settings-dialog');
  return { title: await page.title() };
}
```

Useful options: `--out DIR`, `--viewport desktop,mobile,1280x720`, `--theme light|dark`,
`--selector CSS`, `--wait CSS`, `--full-page`, `--timeout MS`, `--json`.

To produce a test report, prefer the official JSON reporter:

```bash
PLAYWRIGHT_JSON_OUTPUT_NAME=.frontend-debug/playwright-report.json npx playwright test --reporter=json
```

If the project already configures a custom reporter, respect it and use the
official Playwright output instead of forcing this reporter.

## Output

Artifacts are written under `.frontend-debug/<run>/` with a `manifest.json`.
The terminal summary lists screenshot paths first, then diagnostics, then the
manifest path. Use `--json` only when the next step needs structured data.
`report` works offline and does not require Playwright or a browser.

## Rules

- Prefer official Playwright CLI when no diagnostics, batching, or report
  summary is needed.
- Never install packages or browsers automatically. If Playwright or its browser
  is missing, report the error and the official install command.
- Keep generated files under `.frontend-debug`; stop any dev servers you start.
- Do not paste full raw logs or JSON reports into the response. Read the summary
  and reference the saved artifacts.
- If the wrapper lacks a needed capability, write a flow file or fall back to
  the official Playwright CLI; do not grow the wrapper into a framework.
