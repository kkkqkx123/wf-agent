// Flags user-visible strings that bypass the message catalog, and reports
// catalog keys that nothing references anymore.
// Usage: node scripts/check-i18n-coverage.mjs [--strict]
//
// Hardcoded literals are errors (exit 1) except for the value allowlist
// below (brand name, format/boolean literals, language endonyms).
// Unreferenced keys are warnings (exit 0); pass --strict to fail on them,
// since a key added ahead of its call site is a normal intermediate state.
import { readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';

const root = process.cwd();
const srcDir = path.join(root, 'src');
const strict = process.argv.includes('--strict');

// Values that are intentionally not translated: the product brand, data
// format and boolean literals, and language endonyms (shown in their own
// language by convention).
const VALUE_ALLOWLIST = new Set(['wf-agent', 'JSON', 'true', 'false', 'English', '中文']);

function walk(dir, out = []) {
	for (const entry of readdirSync(dir)) {
		const full = path.join(dir, entry);
		if (statSync(full).isDirectory()) {
			if (entry === 'paraglide') continue;
			walk(full, out);
		} else if (full.endsWith('.svelte')) {
			const rel = path.relative(root, full);
			if (rel.startsWith(`src${path.sep}routes`) || rel.startsWith(`src${path.sep}lib${path.sep}components`)) {
				out.push(full);
			}
		}
	}
	return out;
}

const TEXT_NODE = />([A-Za-z][^<>{}]{2,})</g;
const ATTR_LITERAL = /(?:aria-label|title|placeholder)="([A-Z][^"]*)"/g;
const PROP_LITERAL = /(?:label|header):\s*['"]([A-Z][^'"]*)['"]/g;

let errors = 0;
for (const file of walk(srcDir)) {
	const rel = path.relative(root, file);
	const lines = readFileSync(file, 'utf8').split('\n');
	lines.forEach((line, index) => {
		for (const pattern of [TEXT_NODE, ATTR_LITERAL, PROP_LITERAL]) {
			pattern.lastIndex = 0;
			for (const match of line.matchAll(pattern)) {
				if (!VALUE_ALLOWLIST.has(match[1])) {
					console.error(`${rel}:${index + 1}: hardcoded UI string "${match[1]}"`);
					errors += 1;
				}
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
			if (entry === 'paraglide') continue;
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
