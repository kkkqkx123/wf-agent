// OpenAPI contract gate:
// 1. `schema.d.ts` must equal a fresh regeneration from the committed snapshot.
// 2. Untyped response envelopes (`*_Value`) and empty request bodies are
//    tracked in `untyped-allowlist.json`; the list is ratcheted (no additions,
//    removed entries must be deleted in the same change).
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const snapshot = path.join(root, 'crates/app/wf-client/openapi.json');
const schema = path.join(root, 'apps/web-app/src/lib/api/schema.d.ts');
const allowlistPath = path.join(here, 'untyped-allowlist.json');
const writeAllowlist = process.argv.includes('--write-allowlist');

function collectUntyped(spec) {
	const entries = [];
	for (const [pathName, item] of Object.entries(spec.paths ?? {})) {
		for (const [method, op] of Object.entries(item)) {
			if (!op || typeof op !== 'object' || !op.operationId) continue;
			const opId = op.operationId;
			const response =
				op.responses?.['200']?.content?.['application/json']?.schema;
			if (response) {
				const ref = response.$ref ?? '';
				const inlineEmpty =
					!ref &&
					response.type === 'object' &&
					!response.properties &&
					!response.additionalProperties;
				if (ref.includes('_Value') || inlineEmpty) {
					entries.push(`response:${opId} (${method.toUpperCase()} ${pathName})`);
				}
			}
			const request = op.requestBody?.content?.['application/json']?.schema;
			if (request) {
				const ref = request.$ref ?? '';
				const inlineEmpty =
					!ref &&
					(!request.type || request.type === 'object') &&
					!request.properties &&
					!request.additionalProperties;
				if (ref.endsWith('_Value') || ref.endsWith('/Value') || inlineEmpty) {
					entries.push(`request:${opId} (${method.toUpperCase()} ${pathName})`);
				}
			}
		}
	}
	return entries.sort();
}

const spec = JSON.parse(fs.readFileSync(snapshot, 'utf8'));
const current = collectUntyped(spec);

if (writeAllowlist) {
	fs.writeFileSync(
		allowlistPath,
		JSON.stringify({ note: 'Ratchet list; remove entries as endpoints gain typed DTOs.', entries: current }, null, '\t') + '\n',
	);
	console.log(`wrote ${allowlistPath} with ${current.length} entries`);
	process.exit(0);
}

const baseline = new Set(JSON.parse(fs.readFileSync(allowlistPath, 'utf8')).entries ?? []);
const currentSet = new Set(current);
const added = current.filter((entry) => !baseline.has(entry));
const stale = [...baseline].filter((entry) => !currentSet.has(entry));
if (added.length > 0 || stale.length > 0) {
	if (added.length > 0) {
		console.error(`New untyped operations are forbidden (${added.length}):`);
		for (const entry of added.slice(0, 20)) console.error(`  + ${entry}`);
	}
	if (stale.length > 0) {
		console.error(`Stale allowlist entries must be removed (${stale.length}):`);
		for (const entry of stale.slice(0, 20)) console.error(`  - ${entry}`);
	}
	console.error('Run `npm run gen:check:write-allowlist` only after reviewing the diff.');
	process.exit(1);
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'wf-openapi-'));
const tmpOut = path.join(tmpDir, 'schema.d.ts');
try {
	const bin = path.join(here, 'node_modules/.bin/openapi-typescript');
	if (!fs.existsSync(bin)) {
		console.error('Missing tools/openapi-codegen dependencies; run `npm install` first.');
		process.exit(1);
	}
	execFileSync(bin, [snapshot, '-o', tmpOut], { stdio: 'inherit', cwd: here });
	const normalize = (text) => text.replace(/\r\n/g, '\n').trimEnd();
	const fresh = fs.readFileSync(tmpOut, 'utf8');
	const committed = fs.existsSync(schema) ? fs.readFileSync(schema, 'utf8') : '';
	if (normalize(fresh) !== normalize(committed)) {
		console.error('schema.d.ts is stale relative to openapi.json; run `npm run gen`.');
		process.exit(1);
	}
} finally {
	fs.rmSync(tmpDir, { recursive: true, force: true });
}

console.log(
	`schema.d.ts matches openapi.json; untyped allowlist holds ${baseline.size} operations`,
);
