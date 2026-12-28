/**
 * Mock-to-snapshot existence guard.
 *
 * Every route the preview mock registers must correspond to an operation in
 * the backend OpenAPI snapshot (`crates/app/wf-client/openapi.json`). When the
 * backend renames or removes an endpoint, the mock would otherwise keep
 * serving a ghost route and preview would drift away from the real server.
 * Path parameter names are normalized the same way as in the router, so a
 * mock registered with `{id}` still matches a snapshot operation declared
 * with `{anchor_id}`.
 */

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { registerAllRoutes } from './registry';
import { makeRouter } from './router';

const SNAPSHOT = join(process.cwd(), '../../crates/app/wf-client/openapi.json');

function canonical(path: string): string {
	return path.replace(/\{[^}]+\}/g, '{}');
}

function snapshotOperations(): Set<string> {
	const spec = JSON.parse(readFileSync(SNAPSHOT, 'utf8')) as {
		paths?: Record<string, Record<string, unknown>>;
	};
	const operations = new Set<string>();
	for (const [path, methods] of Object.entries(spec.paths ?? {})) {
		for (const method of Object.keys(methods)) {
			if (['get', 'post', 'put', 'delete', 'patch'].includes(method)) {
				operations.add(`${method.toUpperCase()} ${canonical(path)}`);
			}
		}
	}
	return operations;
}

describe('mock snapshot coverage', () => {
	it('only registers routes that exist in the OpenAPI snapshot', () => {
		const router = makeRouter();
		registerAllRoutes(router);
		const operations = snapshotOperations();

		const ghosts = router
			.list()
			.filter(({ method, pattern }) => !operations.has(`${method} ${canonical(pattern)}`))
			.map(({ method, pattern }) => `${method} ${pattern}`);

		expect(
			ghosts,
			`Mock routes missing from the OpenAPI snapshot:\n${ghosts.join('\n')}`,
		).toEqual([]);
	});
});
