/**
 * Preview mock coverage guard.
 *
 * Every literal `/api/v1/...` path referenced by the services layer must have
 * a registered mock route. Without this guard a new service call silently 404s
 * in preview mode and only surfaces as a broken page.
 *
 * Typed calls (`client.GET('/api/v1/...')`), raw helper calls
 * (`request('GET', '/api/v1/...')`) and downloads (`downloadFile('/api/v1/
 * ...')`) are all scanned; template inserts (`${id}`) are normalized the same
 * way the router normalizes `{id}` parameters.
 *
 * A small set of service-reachable endpoints is intentionally not mocked;
 * each one is listed in `PREVIEW_EXEMPT` with the reason preview renders that
 * domain without fixtures. Exemptions are reconciled both ways: an endpoint
 * must be mocked or exempt, and a dead exemption is a failure.
 *
 * Paths built from variables (stream layer, probe console) cannot be resolved
 * statically. Those domains own an executable contract test instead;
 * `conversationTree.test.ts` covers the tree service, and `stream.test.ts`
 * covers the preview SSE frames.
 */

import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { registerAllRoutes } from './registry';
import { makeRouter } from './router';

const SERVICE_DIR = join(process.cwd(), 'src/lib/services');
const CALL = /\.(GET|POST|PUT|PATCH|DELETE)\(\s*['"`](\/api\/v1\/[^'"`]*)['"`]/g;
const REQUEST =
	/\brequest\(\s*['"`](GET|POST|PUT|PATCH|DELETE)['"`]\s*,\s*['"`](\/api\/v1\/[^'"`]*)['"`]/g;
const DOWNLOAD = /\bdownloadFile\(\s*['"`](\/api\/v1\/[^'"`]*)['"`]/g;

/**
 * Service-reachable endpoints that preview intentionally serves as unrouted
 * (the page renders its unavailable state) or that bypass the JSON envelope.
 * Keys are normalized the same way as scanned paths. Keep this list short:
 * an entry here means the preview surface for that domain is a deliberate
 * empty state, not accidental drift.
 */
const PREVIEW_EXEMPT: ReadonlyArray<readonly [method: string, path: string, reason: string]> = [
	// ACP talks to externally installed agent processes; preview has no
	// external-agent backend, so the settings surface renders unavailable.
	['GET', '/api/v1/acp/agents', 'external-agent backend absent in preview'],
	['POST', '/api/v1/acp/agents/{}/probe', 'external-agent backend absent in preview'],
	['POST', '/api/v1/acp/agents/{}/authenticate', 'external-agent backend absent in preview'],
	['PUT', '/api/v1/acp/agents/{}', 'external-agent backend absent in preview'],
	['DELETE', '/api/v1/acp/agents/{}', 'external-agent backend absent in preview'],
	['POST', '/api/v1/acp/sessions', 'external-agent backend absent in preview'],
	['GET', '/api/v1/acp/sessions/{}', 'external-agent backend absent in preview'],
	['DELETE', '/api/v1/acp/sessions/{}', 'external-agent backend absent in preview'],
	['POST', '/api/v1/acp/sessions/{}/turns', 'external-agent backend absent in preview'],
	// Language-server sessions are long-lived workspace processes; the IDE
	// marks LSP unavailable in preview.
	['POST', '/api/v1/lsp/sessions', 'language-server backend absent in preview'],
	['GET', '/api/v1/lsp/sessions/{}', 'language-server backend absent in preview'],
	['GET', '/api/v1/lsp/sessions/{}/diagnostics', 'language-server backend absent in preview'],
	['POST', '/api/v1/lsp/sessions/{}/restart', 'language-server backend absent in preview'],
	['GET', '/api/v1/lsp/status', 'language-server backend absent in preview'],
	// Download-only endpoints outside the JSON envelope; preview downloads
	// serialize fixture JSON through the blob path instead. Both methods are
	// listed because the static scan cannot tell which method the caller
	// passes to `downloadFile`.
	['GET', '/api/v1/query/export', 'download-only endpoint outside the JSON envelope'],
	['POST', '/api/v1/query/export', 'download-only endpoint outside the JSON envelope'],
	['GET', '/api/v1/templates/{}/{}/export', 'download-only endpoint outside the JSON envelope'],
	['POST', '/api/v1/templates/{}/{}/export', 'download-only endpoint outside the JSON envelope'],
	['GET', '/api/v1/workflows/{}/export', 'download-only endpoint outside the JSON envelope'],
	['POST', '/api/v1/workflows/{}/export', 'download-only endpoint outside the JSON envelope'],
	['POST', '/api/v1/agent-definitions/{}/export', 'download-only endpoint outside the JSON envelope'],
	['POST', '/api/v1/file-checkpoint/content', 'download-only endpoint outside the JSON envelope'],
];

/** Normalize template inserts (`${id}`) to the router's `{}` canonical form. */
function canonical(path: string): string {
	return path
		.split('?')[0]
		.replace(/\$\{[^}]+\}/g, '{}')
		.replace(/\{[^}]+\}/g, '{}');
}

interface Endpoint {
	method: string;
	path: string;
	file: string;
}

function referencedEndpoints(): Endpoint[] {
	const endpoints: Endpoint[] = [];
	for (const file of readdirSync(SERVICE_DIR)) {
		if (!file.endsWith('.ts') || file.endsWith('.test.ts')) continue;
		const source = readFileSync(join(SERVICE_DIR, file), 'utf8');
		for (const match of source.matchAll(CALL)) {
			endpoints.push({ method: match[1], path: match[2], file });
		}
		for (const match of source.matchAll(REQUEST)) {
			endpoints.push({ method: match[1], path: match[2], file });
		}
		for (const match of source.matchAll(DOWNLOAD)) {
			endpoints.push({ method: 'GET', path: match[1], file });
			endpoints.push({ method: 'POST', path: match[1], file });
		}
	}
	return endpoints.map((endpoint) => ({ ...endpoint, path: canonical(endpoint.path) }));
}

describe('preview mock coverage', () => {
	const router = makeRouter();
	registerAllRoutes(router);
	const exempt = new Set(PREVIEW_EXEMPT.map(([method, path]) => `${method} ${path}`));

	it('registers a route for every service endpoint', () => {
		const gaps = referencedEndpoints().filter(
			(endpoint) =>
				!router.has(endpoint.method, endpoint.path) &&
				!exempt.has(`${endpoint.method} ${endpoint.path}`),
		);

		const report = gaps.map((gap) => `${gap.method} ${gap.path} (${gap.file})`).join('\n');
		expect(gaps, `Unmocked preview endpoints:\n${report}`).toEqual([]);
	});

	it('keeps exemptions alive', () => {
		const referenced = new Set(
			referencedEndpoints().map((endpoint) => `${endpoint.method} ${endpoint.path}`),
		);
		const dead = PREVIEW_EXEMPT.filter(
			([method, path]) => !referenced.has(`${method} ${path}`) || router.has(method, path),
		).map(([method, path, reason]) => `${method} ${path} (${reason})`);
		expect(dead, `Stale exemptions (endpoint gone or now mocked):\n${dead.join('\n')}`).toEqual(
			[],
		);
	});
});
