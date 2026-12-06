/** Mock routes: unified tasks, transport health, server status/config. */

import {
	backendsView,
	deployJob,
	deployPlan,
	deployProbe,
	deploySources,
	retentionReport,
	retentionSettings,
} from '#lib/fixtures/system';
import { camelToSnakeDeep, type MockRouter } from '../router';

export function registerSystem(router: MockRouter): void {
	router.on('GET', '/api/v1/system/tasks', () => ({
		trigger_executions: 3,
		agent_loops: 2,
		workflows: 1,
	}));
	router.on('GET', '/system/event-health', () => ({
		sse: { live: 1, rejected: 0, overflowed: 0, max: 64 },
		ws: { live: 1 },
	}));
	router.on('GET', '/api/v1/server/status', () => ({
		stopped: false,
		version: 'preview',
		pid: 0,
	}));
	router.on('GET', '/api/v1/server/config', () => ({
		entries: [
			{ key: 'auth.enabled', value: 'false' },
			{ key: 'cors.allowed_origins', value: '*' },
			{ key: 'directory.allow_any_explicit', value: 'true' },
		],
	}));
	router.on('PUT', '/api/v1/server/config', () => ({
		__mockError: true,
		status: 503,
		code: 'SERVICE_UNAVAILABLE',
		message: 'Config updates unavailable',
	}));
	router.on('GET', '/api/v1/system/debug/heap', () => ({
		__mockError: true,
		status: 503,
		code: 'SERVICE_UNAVAILABLE',
		message: 'Heap snapshots are not supported on this platform',
	}));

	// ---------- remote backends + deployment ----------
	router.on('GET', '/api/v1/system/backends', () => backendsView);
	router.on('GET', '/api/v1/system/backends/{name}/deploy', () => ({
		sources: deploySources,
	}));
	router.on('GET', '/api/v1/system/backends/{name}/deploy/jobs', () => [deployJob()]);
	router.on('GET', '/api/v1/system/backends/{name}/deploy/jobs/{id}', (params) =>
		deployJob(params.id),
	);
	router.on('POST', '/api/v1/system/backends/{name}/deploy', (_p, _q, body) => ({
		...deployJob(),
		action: typeof body?.action === 'string' ? body.action : 'install',
	}));
	router.on('POST', '/api/v1/system/backends/{name}/deploy/jobs/{id}/cancel', () => ({}));
	router.on('POST', '/api/v1/system/backends/{name}/deploy/plan', (_p, _q, body) => ({
		...deployPlan,
		action: typeof body?.action === 'string' ? body.action : 'install',
	}));
	router.on('POST', '/api/v1/system/backends/{name}/deploy/probe', () => deployProbe);

	// ---------- retention ----------
	router.on('GET', '/api/v1/system/retention', () => camelToSnakeDeep(retentionSettings));
	router.on('PUT', '/api/v1/system/retention', (_p, _q, body) =>
		camelToSnakeDeep((body ?? {}) as Record<string, unknown>),
	);
	router.on('POST', '/api/v1/system/retention/scan', (_p, _q, body) => ({
		...retentionReport,
		dry_run: body?.dry_run !== false,
	}));

	// ---------- event store ----------
	router.on('DELETE', '/api/v1/events', () => ({}));
}
