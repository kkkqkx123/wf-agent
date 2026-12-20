// Flags UI conventions that have a shared owner, so a page cannot quietly
// re-introduce a parallel surface, control or type scale.
// Usage: node scripts/check-ui-conventions.mjs
//
// Each rule names the owner that should be used instead. Element rules are
// matched on whole tags (multi-line attributes included); line rules look at
// one line at a time. Neither catches every way to hand-roll a style, only
// the shapes that regress in review.
import { readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';

const root = process.cwd();
const srcDir = path.join(root, 'src');

/** Files that own a rule, and so may legitimately use the raw form. */
const OWNERS = new Set([
	'src/app.css',
	'src/lib/ui/components/Card.svelte',
	'src/lib/ui/components/DataTable.svelte',
	'src/lib/ui/components/Select.svelte',
	'src/lib/ui/components/Checkbox.svelte',
	'src/lib/ui/components/Slider.svelte',
	'src/lib/ui/components/Input.svelte',
	'src/lib/ui/components/NumberInput.svelte',
	'src/lib/ui/components/Textarea.svelte',
	'src/lib/ui/components/Segmented.svelte',
	'src/lib/ui/components/ConfirmButton.svelte',
	'src/lib/ui/components/Chip.svelte',
	'src/lib/ui/components/Kbd.svelte',
	'src/lib/components/layout/PageShell.svelte',
	'src/lib/components/layout/PageState.svelte',
]);

/** Files that own text-selection semantics: shared atoms, pure shell
 * chrome, floating layers, dialog and sheet frames, canvas and SVG
 * surfaces, and the diff / JSON-editor gutters. Pages and domain
 * components must not add selection classes of their own. */
const SELECTION_OWNERS = new Set([
	'src/lib/ui/components/DataTable.svelte',
	'src/lib/ui/components/Dialog.svelte',
	'src/lib/ui/components/DiffView.svelte',
	'src/lib/ui/components/DropdownMenu.svelte',
	'src/lib/ui/components/FloatingPanel.svelte',
	'src/lib/ui/components/JsonEditor.svelte',
	'src/lib/ui/components/Segmented.svelte',
	'src/lib/ui/components/Select.svelte',
	'src/lib/ui/components/Sheet.svelte',
	'src/lib/ui/components/ContextMenu.svelte',
	'src/lib/components/layout/AppShell.svelte',
	'src/lib/components/layout/CommandPalette.svelte',
	'src/lib/components/layout/Sidebar.svelte',
	'src/lib/components/layout/StatusBar.svelte',
	'src/lib/components/layout/TopBar.svelte',
	'src/lib/components/layout/WorkspaceSwitcher.svelte',
	'src/lib/components/chat/ChatSessionRail.svelte',
	'src/lib/components/chat/ChatSessionList.svelte',
	'src/lib/components/chat/TreeCanvas.svelte',
	'src/lib/components/domain/GraphCanvas.svelte',
	'src/lib/components/domain/GraphOverview.svelte',
	'src/lib/components/domain/git/GitStatusBar.svelte',
	'src/lib/components/domain/ide/IdeStatusBar.svelte',
]);

/** Raw elements that are the deliberate core of a bespoke widget. */
const EXEMPT = new Map([
	[
		'src/lib/ui/components/JsonEditor.svelte',
		'The textarea is an invisible input layer under the highlighted pre.',
	],
	[
		'src/lib/components/domain/ide/IdeQuickOpen.svelte',
		'The search field is transparent: the dialog row supplies the chrome.',
	],
	[
		'src/lib/components/pty/PtyPanel.svelte',
		'The rename field is transparent: the session chip supplies the chrome.',
	],
]);

/** Raw Tailwind palette hues; semantic tokens own every color role. */
const PALETTE_HUES = [
	'slate',
	'gray',
	'zinc',
	'neutral',
	'stone',
	'red',
	'orange',
	'amber',
	'yellow',
	'lime',
	'green',
	'emerald',
	'teal',
	'cyan',
	'sky',
	'blue',
	'indigo',
	'violet',
	'purple',
	'fuchsia',
	'pink',
	'rose',
];

/** Rules matched against a single line. */
const LINE_RULES = [
	{
		owner: 'the `surface` utility',
		pattern: /rounded-(lg|xl) border border-border bg-(card|popover)/,
	},
	{ owner: 'the shared shadow tokens', pattern: /\bshadow-(sm|md|lg|xl|2xl)\b/ },
	{ owner: 'the radius tokens', pattern: /\brounded-sm\b/ },
	{ owner: 'the type scale tokens', pattern: /\btext-(xs|sm|base|lg|xl|2xl|3xl)\b/ },
	{ owner: 'the type scale tokens', pattern: /:global\(\.text-/ },
	{
		owner: 'the semantic status tokens (success / warning / destructive / info)',
		pattern: new RegExp(
			`\\b(?:text|bg|border|ring|fill|stroke|decoration|outline)-(${PALETTE_HUES.join('|')})-\\d{2,3}\\b`,
		),
	},
	{
		owner: 'the page shell',
		pattern: /\b(page-container|page-content|page-body)\b/,
		routesOnly: true,
	},
	{ owner: 'the layer tokens', pattern: /\bz-(?:\[[^\]]*\]|\d+)\b|z-index\s*:/ },
	{
		owner: 'the Chip component or chipClass',
		pattern: /\brounded border\b.*\btext-micro\b|\btext-micro\b.*\brounded border\b/,
	},
	{
		owner: 'the shared chrome and atom selection rules',
		pattern: /\b(select-none|select-text|select-all|select-auto)\b|user-select\s*:/,
		selectionOwned: true,
	},
];

/** Rules matched against a whole element tag. */
const ELEMENT_RULES = [
	{ owner: 'the DataTable component', pattern: /<table\b[\s\S]*?>/ },
	{ owner: 'the Select component', pattern: /<select\b[\s\S]*?>/ },
	{ owner: 'the Checkbox component', pattern: /<input\b[\s\S]*?type="checkbox"/ },
	{ owner: 'the Slider component', pattern: /<input\b[\s\S]*?type="range"/ },
	{ owner: 'the Textarea component', pattern: /<textarea\b[\s\S]*?>/ },
	{
		owner: 'an input atom',
		pattern: /<input\b(?:(?!>)[\s\S])*?>/,
		skip: (tag) => tag.includes('type="file"'),
	},
	{ owner: 'the Kbd component', pattern: /<kbd\b(?:(?!>)[\s\S])*?>/ },
	{
		owner: 'the icon size scale',
		pattern: /<Icon\b(?:(?!>)[\s\S])*?>/,
		skip: (tag) => !/\bsize=\{\d+\}/.test(tag),
	},
	{
		owner: 'the icon size scale',
		pattern: /<IconButton\b(?:(?!>)[\s\S])*?>/,
		skip: (tag) => !/\biconSize=\{\d+\}/.test(tag),
	},
];

/** Color names defined by @theme in app.css, keyed by their first segment. */
function collectThemeColorTokens() {
	const names = new Set();
	try {
		const css = readFileSync(path.join(root, 'src', 'app.css'), 'utf8');
		for (const match of css.matchAll(/--color-([a-z0-9-]+):/g)) {
			names.add(match[1].split('-')[0]);
		}
	} catch {
		// A missing stylesheet leaves the check to the built-in colors below.
	}
	return names;
}

/** Colors Tailwind ships regardless of the @theme mapping. */
const BUILTIN_COLORS = new Set([
	...PALETTE_HUES,
	'black',
	'white',
	'transparent',
	'current',
	'inherit',
	'none',
]);

/** First segments after a color-capable prefix that are not colors at all:
 * type steps, alignment and transforms, border and background shapes, and
 * custom renderer classes that merely look like colors. */
const NON_COLORS = new Set([
	'xs',
	'sm',
	'base',
	'lg',
	'xl',
	'heading',
	'title',
	'body',
	'caption',
	'small',
	'micro',
	'left',
	'center',
	'right',
	'justify',
	'start',
	'end',
	'wrap',
	'nowrap',
	'pretty',
	'balance',
	'ellipsis',
	'uppercase',
	'lowercase',
	'capitalize',
	't',
	'r',
	'b',
	'l',
	'x',
	'y',
	's',
	'e',
	'solid',
	'dashed',
	'dotted',
	'double',
	'hidden',
	'collapse',
	'separate',
	'inset',
	'offset',
	'gradient',
	'no',
	'cover',
	'contain',
	'fixed',
	'local',
	'scroll',
	'repeat',
	'round',
	'space',
	'clip',
	'bottom',
	'top',
	'origin',
	'spacing',
	'node',
]);

/** Utility prefixes that accept a color, matched up to the first segment. */
const COLOR_CLASS = /\b(?:text|bg|border|ring|fill|stroke|decoration|outline)-([a-z][a-z0-9]*)/g;

/** Flags color utilities whose name resolves to no token. With the @theme
 * mapping, the built-in palette and the known non-color shapes covered
 * above, leftovers are typos like `text-error` that silently render
 * nothing. */
function checkColorClasses(rel, source, definedColors) {
	source.split('\n').forEach((line, index) => {
		if (!/\bclass\b/.test(line)) return;
		for (const match of line.matchAll(new RegExp(COLOR_CLASS.source, 'g'))) {
			// Inside var(--border-strong) the token reference itself matches
			// the prefix; a leading dash means a custom property, not a class.
			if (line.charAt(match.index - 1) === '-') continue;
			// CSS properties (`stroke-width:`) and SVG attributes
			// (`stroke-linecap=`) share the prefixes but are not classes.
			const after = line.charAt(match.index + match[0].length);
			if (after === ':' || after === '=') continue;
			const name = match[1];
			if (definedColors.has(name) || BUILTIN_COLORS.has(name) || NON_COLORS.has(name)) continue;
			errors += 1;
			console.error(`${rel}:${index + 1}: "${match[0]}" bypasses the @theme color tokens`);
		}
	});
}

function walk(dir, out = []) {
	for (const entry of readdirSync(dir)) {
		const full = path.join(dir, entry);
		if (statSync(full).isDirectory()) {
			if (entry === 'paraglide' || entry === 'node_modules') continue;
			walk(full, out);
		} else if (entry.endsWith('.svelte')) {
			out.push(full);
		}
	}
	return out;
}

function lineOf(text, offset) {
	let line = 1;
	for (let i = text.indexOf('\n'); i !== -1 && i < offset; i = text.indexOf('\n', i + 1)) {
		line += 1;
	}
	return line;
}

let errors = 0;
const themeColors = collectThemeColorTokens();
for (const file of walk(srcDir)) {
	const rel = path.relative(root, file).split(path.sep).join('/');
	if (OWNERS.has(rel)) continue;
	const exempt = EXEMPT.has(rel);
	const source = readFileSync(file, 'utf8');
	const isRoute = rel.startsWith('src/routes/');

	source.split('\n').forEach((line, index) => {
		for (const rule of LINE_RULES) {
			if (rule.routesOnly && !isRoute) continue;
			if (rule.selectionOwned && SELECTION_OWNERS.has(rel)) continue;
			const match = rule.pattern.exec(line);
			if (!match) continue;
			errors += 1;
			console.error(`${rel}:${index + 1}: "${match[0]}" bypasses ${rule.owner}`);
		}
	});

	checkColorClasses(rel, source, themeColors);

	if (exempt) continue;

	// A route may compose a header inside the shell, but never own one alone.
	if (isRoute && /PageHeader\.svelte/.test(source) && !/PageShell\.svelte/.test(source)) {
		errors += 1;
		console.error(`${rel}: route imports PageHeader without PageShell`);
	}

	for (const rule of ELEMENT_RULES) {
		const pattern = new RegExp(rule.pattern.source, 'g');
		for (const match of source.matchAll(pattern)) {
			if (rule.skip?.(match[0])) continue;
			errors += 1;
			const tag = match[0].split('\n')[0];
			console.error(`${rel}:${lineOf(source, match.index)}: "${tag}" bypasses ${rule.owner}`);
		}
	}
}

if (errors > 0) {
	console.error(`UI convention check FAILED: ${errors} finding(s).`);
	process.exit(1);
}
console.log('UI convention check OK.');
