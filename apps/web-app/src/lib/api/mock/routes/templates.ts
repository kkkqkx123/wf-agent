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
	// Template imports return a stable preview id; exports return empty payloads.
	router.on('POST', '/api/v1/templates/node/import', () => 'preview-template-id');
	router.on('POST', '/api/v1/templates/trigger/import', () => 'preview-template-id');
	router.on('POST', '/api/v1/agent-definitions/import', () => 'preview-template-id');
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
