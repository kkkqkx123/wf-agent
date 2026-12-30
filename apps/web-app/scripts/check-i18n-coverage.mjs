// Flags user-visible strings that bypass the message catalog, and reports
// catalog keys that nothing references anymore.
// Usage: node scripts/check-i18n-coverage.mjs [--strict]
//
// Hardcoded literals are errors (exit 1) except for the value allowlist
// below (brand name, format/boolean literals, language endonyms).
// Unreferenced keys are warnings (exit 0); pass --strict to fail on them,
// since a key added ahead of its call site is a normal intermediate state.
//
// Scope: every .svelte/.svelte.ts/.ts file under src except the generated
// paraglide output, preview fixtures, API mocks and tests. Markup rules
// (text nodes, attributes) apply to .svelte files only; code rules (object
// literal labels, prop defaults, toast titles) apply to all three.
//
// Text nodes are matched on the markup with script and style blocks removed,
// so a literal that Prettier wrapped onto its own line is still seen.
//
// Known boundary (kept out deliberately, review by hand): string literals
// inside template expressions (e.g. ternary branches), dynamic toast/detail
// arguments that pass backend or validator messages through (e.message,
// describeFailure(), problems.join()), and interpolated filename/count
// fragments. The toast rule only inspects the first argument.
import { readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';

const root = process.cwd();
const srcDir = path.join(root, 'src');
const strict = process.argv.includes('--strict');

// Values that are intentionally not translated: the product brand, data
// format and boolean literals, protocol wire tokens, metric acronyms and
// language endonyms (shown in their own language by convention).
const VALUE_ALLOWLIST = new Set([
	'wf-agent',
	'JSON',
	'true',
	'false',
	'bearer',
	'native',
	'x-api-key',
	'x-goog-api-key',
	// Event-type and timezone wire tokens shown verbatim as form examples.
	'NODE_CUSTOM_EVENT',
	'UTC',
	'TTFT',
	'English',
	'中文',
	// Units and key names stay verbatim in every locale.
	'ms',
	'KB',
	'px',
]);

// Preview fixtures and API mocks carry deliberately untranslated sample
// content; tests assert on literal strings by design.
function skipped(full) {
	const rel = path.relative(root, full);
	const segments = rel.split(path.sep);
	if (segments.includes('paraglide')) return true;
	if (segments.includes('fixtures') || segments.includes('mock')) return true;
	if (full.endsWith('.test.ts') || full.endsWith('.test.svelte')) return true;
	return false;
}

function walk(dir, out = []) {
	for (const entry of readdirSync(dir)) {
		const full = path.join(dir, entry);
		if (statSync(full).isDirectory()) {
			walk(full, out);
		} else if (
			(full.endsWith('.svelte') || full.endsWith('.svelte.ts') || full.endsWith('.ts')) &&
			!skipped(full)
		) {
			out.push(full);
		}
	}
	return out;
}

const TEXT_NODE = />([^<>{}]+)</g;
const SCRIPT_OR_STYLE = /<(script|style)\b[\s\S]*?<\/\1>/g;
const ATTR_LITERAL = /(?:aria-label|aria-description|title|placeholder|alt|value)="([A-Z][^"]*)"/g;
const PROP_LITERAL = /(?:label|header|title|description):\s*['"]([A-Z][^'"]*)['"]/g;
const PROP_DEFAULT =
	/(?:title|label|ariaLabel|description|discardLabel|saveLabel|cancelLabel|confirmLabel|emptyLabel|placeholderText|message)\s*=\s*['"]([A-Z][^'"]*)['"]/g;
const TOAST_LITERAL = /toasts\.(?:success|error|info|warning)\(\s*(['"])([A-Za-z])/g;

function report(rel, index, value) {
	if (!VALUE_ALLOWLIST.has(value)) {
		console.error(`${rel}:${index + 1}: hardcoded UI string "${value}"`);
		return 1;
	}
	return 0;
}

function lineAt(text, offset) {
	let line = 0;
	for (
		let position = text.indexOf('\n');
		position !== -1 && position < offset;
		position = text.indexOf('\n', position + 1)
	) {
		line += 1;
	}
	return line;
}

let errors = 0;
for (const file of walk(srcDir)) {
	const rel = path.relative(root, file);
	const isMarkup = file.endsWith('.svelte');
	const source = readFileSync(file, 'utf8');

	if (isMarkup) {
		const markup = source.replace(SCRIPT_OR_STYLE, (block) =>
			'\n'.repeat(block.split('\n').length - 1),
		);
		for (const match of markup.matchAll(TEXT_NODE)) {
			const value = match[1].replace(/\s+/g, ' ').trim();
			// Only prose is a finding: symbols, numbers and units alone are data.
			if (!/^[A-Za-z][A-Za-z0-9 ,.'\-:/()%+]{2,}$/.test(value)) continue;
			errors += report(rel, lineAt(markup, match.index), value);
		}
	}

	source.split('\n').forEach((line, index) => {
		const patterns = isMarkup
			? [ATTR_LITERAL, PROP_LITERAL, PROP_DEFAULT, TOAST_LITERAL]
			: [PROP_LITERAL, PROP_DEFAULT, TOAST_LITERAL];
		for (const pattern of patterns) {
			pattern.lastIndex = 0;
			for (const match of line.matchAll(pattern)) {
				errors += report(rel, index, match[match.length - 1]);
			}
		}
	});
}

if (errors > 0) {
	console.error(`i18n coverage check FAILED: ${errors} hardcoded string(s) outside the allowlist.`);
	process.exit(1);
}
console.log('i18n coverage check OK: no hardcoded UI strings.');

// Dead-key report: every key in messages/en.json should appear as a quoted
// reference somewhere under src (call site or MessageKey-typed field).
const messages = JSON.parse(readFileSync(path.join(root, 'messages', 'en.json'), 'utf8'));
const sources = [];
(function collect(dir) {
	for (const entry of readdirSync(dir)) {
		const full = path.join(dir, entry);
		if (statSync(full).isDirectory()) {
			if (path.basename(full) === 'paraglide') continue;
			collect(full);
		} else if (full.endsWith('.svelte') || full.endsWith('.ts')) {
			sources.push(readFileSync(full, 'utf8'));
		}
	}
})(srcDir);
const body = sources.join('\n');
const dead = Object.keys(messages).filter(
	(key) => !body.includes(`'${key}'`) && !body.includes(`"${key}"`),
);
if (dead.length > 0) {
	console.warn(`i18n dead keys (${dead.length}):\n${dead.join('\n')}`);
	if (strict) process.exit(1);
} else {
	console.log('i18n dead-key check OK: every key is referenced.');
}
