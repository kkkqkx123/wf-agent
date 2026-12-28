/** Mock routes: events, health, storage, favorites and analysis. */

import {
	overviewMetrics,
	queryResult,
	perfNodes,
	events,
	dependencies,
	diagnostics,
	codeContextDiagnostic,
	deadLetterList,
	integrationReport,
} from '#lib/fixtures/insights';
import { agentLoops } from '#lib/fixtures/agentLoops';
import { FIXTURE_EPOCH } from '#lib/fixtures/clock';
import { mentionCandidates, searchHits } from '#lib/fixtures/system';
import { camelToSnakeDeep, pageView, type MockRouter } from '../router';

export function registerInsights(router: MockRouter): void {
	// ---------- events ----------
	router.on('GET', '/api/v1/events', (_p, query) => {
		return pageView(camelToSnakeDeep(events), +(query.limit ?? 50), +(query.offset ?? 0));
	});
	router.on('GET', '/api/v1/events/search', (_p, query) => {
		return pageView(camelToSnakeDeep(events), +(query.limit ?? 50), +(query.offset ?? 0));
	});
	router.on('GET', '/api/v1/events/size', () => {
		return events.length;
	});

	// ---------- dependencies + health ----------
	router.on('GET', '/api/v1/dependencies/audit', () => camelToSnakeDeep(dependencies));
	router.on('GET', '/health', () => ({
		ready: true,
		storage: 'sqlite',
		persistence: { mode: 'single', db: 'wf.db' },
	}));
	router.on('GET', '/api/v1/info', () => ({
		apiVersion: 'v1',
		version: '1.0.0',
		name: 'wf-agent',
		timestamp: new Date(FIXTURE_EPOCH).toISOString(),
		max_images_per_turn: 8,
		max_image_bytes: 10 * 1024 * 1024,
		max_images_total_bytes: 20 * 1024 * 1024,
		allowed_image_media_types: ['image/png', 'image/jpeg', 'image/gif', 'image/webp'],
		allowed_image_exts: ['png', 'jpg', 'jpeg', 'gif', 'webp'],
		max_attachments_per_turn: 8,
		max_attachment_chars: 64000,
		max_attachments_total_chars: 256000,
	}));
	// Preview star set seeded from starred fixtures; toggles mutate it so
	// the session rail stays interactive without a live backend.
	const previewStars = new Set(
		agentLoops.filter((loop) => loop.starred).map((loop) => `agent_loop:${loop.id}`),
	);
	const toFavorite = (key: string) => {
		const separator = key.indexOf(':');
		return {
			kind: key.slice(0, separator),
			id: key.slice(separator + 1),
			pinned: false,
			tags: [],
		};
	};
	router.on('GET', '/api/v1/favorites', (_p, query) => {
		const kind = String(query.kind ?? '').trim();
		const keys = [...previewStars].filter((key) => !kind || key.startsWith(`${kind}:`));
		return pageView(keys.map(toFavorite), +(query.limit ?? 50), +(query.offset ?? 0));
	});
	router.on('PUT', '/api/v1/favorites/{kind}/{id}', (params) => {
		previewStars.add(`${params.kind}:${params.id}`);
		return { ok: true };
	});
	router.on('DELETE', '/api/v1/favorites/{kind}/{id}', (params) => {
		previewStars.delete(`${params.kind}:${params.id}`);
		return { ok: true };
	});
	router.on('GET', '/api/v1/storage/diagnose', () => camelToSnakeDeep(diagnostics));
	router.on('GET', '/api/v1/system/code-context', () => camelToSnakeDeep(codeContextDiagnostic));
	router.on('GET', '/api/v1/system/integrations', () => camelToSnakeDeep(integrationReport));
	router.on('POST', '/api/v1/system/code-context/reindex', () =>
		camelToSnakeDeep(codeContextDiagnostic),
	);
	router.on('GET', '/api/v1/system/code-context/dead-letters', () =>
		camelToSnakeDeep(deadLetterList),
	);
	router.on('POST', '/api/v1/system/code-context/dead-letters/retry', () => ({
		success: true,
		affected: 1,
		message: 'retry queued for 1 file',
	}));
	router.on('POST', '/api/v1/system/code-context/dead-letters/acknowledge', () => ({
		success: true,
		affected: 1,
		message: 'acknowledged every module of the file',
	}));
	router.on('GET', '/api/v1/storage/stats', () => ({
		files: 128,
		total_bytes: 4_120_000,
		oldest: new Date(FIXTURE_EPOCH - 86_400_000).toISOString(),
		newest: new Date(FIXTURE_EPOCH).toISOString(),
	}));

	// ---------- insights / analysis ----------
	router.on('POST', '/api/v1/query', () => camelToSnakeDeep(queryResult));
	router.on('GET', '/api/v1/analysis/stats/top-node-types', () => camelToSnakeDeep(perfNodes));
	router.on('GET', '/api/v1/analysis/stats', () => ({
		executions_24h: overviewMetrics.find((m) => m.label === 'Completed 24h')?.value ?? 0,
		running: overviewMetrics.find((m) => m.label === 'Running')?.value ?? 0,
		failed_24h: overviewMetrics.find((m) => m.label === 'Failed 24h')?.value ?? 0,
	}));

	// ---------- cross-source search + mentions ----------
	router.on('GET', '/api/v1/search', (_p, query) => {
		const q = String(query.q ?? '')
			.trim()
			.toLowerCase();
		const types = String(query.types ?? '')
			.split(',')
			.map((entry) => entry.trim())
			.filter(Boolean);
		const items = searchHits.filter((hit) => {
			if (types.length > 0 && !types.includes(hit.type)) return false;
			if (!q) return true;
			return (
				hit.label.toLowerCase().includes(q) ||
				hit.id.toLowerCase().includes(q) ||
				(hit.description ?? '').toLowerCase().includes(q)
			);
		});
		return {
			query: String(query.q ?? ''),
			items,
			total: items.length,
			truncated: false,
			next_cursor: null,
		};
	});
	router.on('GET', '/api/v1/mentions/search', (_p, query) => {
		const q = String(query.q ?? '')
			.trim()
			.toLowerCase();
		const kinds = String(query.kinds ?? '')
			.split(',')
			.map((entry) => entry.trim())
			.filter(Boolean);
		const items = mentionCandidates.filter((candidate) => {
			if (kinds.length > 0 && !kinds.includes(candidate.kind)) return false;
			if (!q) return true;
			return (
				candidate.label.toLowerCase().includes(q) ||
				candidate.keywords.some((keyword) => keyword.includes(q))
			);
		});
		return { items };
	});
}
