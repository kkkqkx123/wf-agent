/**
 * Preview mock coverage guard.
 *
 * Every literal `/api/v1/...` path referenced by the services layer must have
 * a registered mock route. Without this guard a new service call silently 404s
 * in preview mode and only surfaces as a broken page.
 *
 * Paths built through helpers (`request(...)`) or the fetch-based stream layer
 * cannot be resolved statically. Those domains own an executable contract
 * test instead; `conversationTree.test.ts` covers the tree service, and
 * `stream.test.ts` covers the preview SSE frames.
 */

import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { registerAllRoutes } from './registry';
import { makeRouter } from './router';

const SERVICE_DIR = join(process.cwd(), 'src/lib/services');
const CALL = /\.(GET|POST|PUT|PATCH|DELETE)\(\s*['"`](\/api\/v1\/[^'"`]*)['"`]/g;

function referencedEndpoints(): Array<{ method: string; path: string; file: string }> {
	const endpoints: Array<{ method: string; path: string; file: string }> = [];
	for (const file of readdirSync(SERVICE_DIR)) {
		if (!file.endsWith('.ts') || file.endsWith('.test.ts')) continue;
		const source = readFileSync(join(SERVICE_DIR, file), 'utf8');
		for (const match of source.matchAll(CALL)) {
			endpoints.push({
				method: match[1],
				path: match[2].split('?')[0],
				file,
			});
		}
	}
	return endpoints;
}

describe('preview mock coverage', () => {
	it('registers a route for every service endpoint', () => {
		const router = makeRouter();
		registerAllRoutes(router);

		const gaps = referencedEndpoints().filter(
			(endpoint) => !router.has(endpoint.method, endpoint.path),
		);

		const report = gaps.map((gap) => `${gap.method} ${gap.path} (${gap.file})`).join('\n');
		expect(gaps, `Unmocked preview endpoints:\n${report}`).toEqual([]);
	});
});
