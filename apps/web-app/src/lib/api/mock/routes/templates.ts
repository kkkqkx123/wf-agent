/** Mock routes: node / trigger / workflow / agent templates and imports. */

import { templates } from '#lib/fixtures/insights';
import { FIXTURE_EPOCH } from '#lib/fixtures/clock';
import { camelToSnakeDeep, pageView, type MockRouter } from '../router';

export function registerTemplates(router: MockRouter): void {
	// ---------- templates ----------
	router.on('GET', '/api/v1/templates/library', (_p, query) => {
		void query;
		// The real endpoint answers with a bare array; usage counts use the
		// backend field name so the shared service maps them directly. The
		// visibility and lifecycle flags default to the published preview
		// state, and timestamps are Unix milliseconds.
		return camelToSnakeDeep(
			templates.map((t) => ({
				...t,
				usage_count: t.usage,
				is_public: true,
				enabled: true,
				is_system: false,
				is_published: t.featured,
				created_at: FIXTURE_EPOCH,
				updated_at: FIXTURE_EPOCH,
			})),
		);
	});
	router.on('GET', '/api/v1/templates/library/featured', () => {
		return camelToSnakeDeep(templates.filter((t) => t.featured));
	});
	router.on('GET', '/api/v1/templates/library/popular', () => {
		return camelToSnakeDeep([...templates].sort((a, b) => b.usage - a.usage).slice(0, 6));
	});
	router.on('GET', '/api/v1/templates/node', (_p, query) => {
		const nodeTemplates = templates.filter((t) => t.kind === 'node');
		return pageView(camelToSnakeDeep(nodeTemplates), +(query.limit ?? 50), +(query.offset ?? 0));
	});
	router.on('GET', '/api/v1/templates/trigger', (_p, query) => {
		const triggerTemplates = templates.filter((t) => t.kind === 'trigger');
		return pageView(camelToSnakeDeep(triggerTemplates), +(query.limit ?? 50), +(query.offset ?? 0));
	});
	// Detail routes: path params never reach the mock, so serve the first
	// fixture of the requested registry as sample data.
	router.on('GET', '/api/v1/templates/node/{id}', () => {
		return camelToSnakeDeep(templates.find((t) => t.kind === 'node') ?? undefined);
	});
	router.on('GET', '/api/v1/templates/trigger/{id}', () => {
		return camelToSnakeDeep(templates.find((t) => t.kind === 'trigger') ?? undefined);
	});
	router.on('GET', '/api/v1/agent-definitions/{id}', () => {
		return camelToSnakeDeep(templates.find((t) => t.kind === 'agent') ?? undefined);
	});
	// Portable config export/preview/import share one surface for every kind.
	router.on('GET', '/api/v1/definitions/{kind}/{id}/export', (params, query) => ({
		apiVersion: 'wf.resource/v1',
		kind: params.kind,
		id: params.id,
		source: query.source === 'draft' ? 'draft' : 'formal',
		baseRevision: 0,
		spec: {},
	}));
	router.on('POST', '/api/v1/definitions/import/preview', (_p, _q, body) => {
		const row = (body ?? {}) as {
			envelope?: { kind?: string; id?: string; spec?: { name?: string } };
			mode?: string;
			target_id?: string;
		};
		const kind = row.envelope?.kind ?? 'workflow';
		const sourceId = row.envelope?.id ?? '';
		const targetId = row.mode === 'draft' ? (row.target_id ?? sourceId) : 'preview-import-id';
		return {
			kind,
			source_id: sourceId,
			target_id: targetId,
			name: row.envelope?.spec?.name ?? sourceId,
			exists: row.mode === 'draft',
			mode: row.mode ?? 'create',
			can_apply: true,
			errors: [],
			warnings: [],
			conflict: null,
			base_revision: 0,
			current_revision: 0,
			draft_revision: null,
			current_draft_revision: null,
			impact: null,
		};
	});
	router.on('POST', '/api/v1/definitions/import', (_p, _q, body) => {
		const row = (body ?? {}) as { envelope?: { kind?: string; id?: string }; mode?: string };
		return {
			kind: row.envelope?.kind ?? 'workflow',
			resource_id: row.envelope?.id ?? 'preview-import-id',
			source_id: row.envelope?.id ?? '',
			mode: row.mode ?? 'create',
			draft_revision: row.mode === 'draft' ? 1 : null,
			warnings: [],
			impact: null,
		};
	});
	router.on('GET', '/api/v1/agent-definitions/{id}/export', () => ({}));
	// Publishing answers with the definition id it acted on.
	router.on('POST', '/api/v1/workflows/{id}/publish', (params) => params.id);
	router.on('POST', '/api/v1/workflows/{id}/unpublish', (params) => params.id);
	router.on('POST', '/api/v1/agent-definitions/{id}/publish', (params) => params.id);
	router.on('POST', '/api/v1/agent-definitions/{id}/unpublish', (params) => params.id);
	// Unified instantiation clone answers the new entry id plus its kind
	// for every kind, matching the backend envelope shape.
	router.on('POST', '/api/v1/templates/library/{id}/clone', (params, _query, body) => {
		const kind =
			body && typeof body === 'object' && typeof body.kind === 'string' ? body.kind : 'workflow';
		return { id: `${params.id}-clone`, kind };
	});
}
