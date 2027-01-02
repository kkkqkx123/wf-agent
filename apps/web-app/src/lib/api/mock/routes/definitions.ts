/** Mock routes: the definition capabilities shared by every editable kind.
 *
 * Drafts, versions and edit locks exist for workflows and agents alike.
 * The mock keeps the endpoint surface identical to the backend so the
 * shared service finds the same routes in preview and in production.
 */

import { FIXTURE_EPOCH } from '#lib/fixtures/clock';
import {
	nodeTemplateRecords,
	templateDraftRecords,
	templateVersionRecords,
	triggerTemplateRecords,
	type TemplateDraftRecord,
	type TemplateRecord,
} from '#lib/fixtures/definitions';
import { camelToSnakeDeep, pageView, type MockRouter } from '../router';

const WORKFLOW_DRAFT = {
	id: 'wf-release-train',
	name: 'Release pipeline (draft)',
	description: 'Builds, signs and publishes a release bundle.',
	version: '3.1.0',
	nodes: [
		{ id: 'build', name: 'Build', node_type: 'script' },
		{ id: 'sign', name: 'Sign', node_type: 'script' },
	],
	edges: [{ source_node_id: 'build', target_node_id: 'sign', edge_type: 'default' }],
	updated_at: FIXTURE_EPOCH,
};

const AGENT_DRAFT = {
	id: 'tpl-6',
	name: 'Triage agent (draft)',
	description: 'Reads an incident and proposes the next action.',
	version: '0.4.0',
	config: { system_prompt_template_id: 'incident-triage' },
	updated_at: FIXTURE_EPOCH,
};

const AGENT_VERSIONS = [
	{
		id: 'triage-agent',
		name: 'Triage agent',
		description: 'Reads an incident and proposes the next action.',
		version: '0.4.0',
		config: { system_prompt_template_id: 'incident-triage' },
		created_at: FIXTURE_EPOCH,
		updated_at: FIXTURE_EPOCH,
	},
	{
		id: 'triage-agent',
		name: 'Triage agent',
		description: 'Reads an incident and proposes the next action.',
		version: '0.3.0',
		config: { system_prompt_template_id: 'incident-triage' },
		created_at: FIXTURE_EPOCH,
		updated_at: FIXTURE_EPOCH,
	},
];

function lockHolder(body: unknown): {
	owner_id: string;
	owner_name: string;
	expires_at: number;
	lease_id: string;
} {
	const row = (body ?? {}) as {
		owner_id?: unknown;
		owner_name?: unknown;
		lease_id?: unknown;
	};
	return {
		owner_id: typeof row.owner_id === 'string' && row.owner_id ? row.owner_id : 'preview-owner',
		owner_name:
			typeof row.owner_name === 'string' && row.owner_name ? row.owner_name : 'Preview Owner',
		expires_at: FIXTURE_EPOCH,
		lease_id: typeof row.lease_id === 'string' && row.lease_id ? row.lease_id : 'lease-preview',
	};
}

function draftValidation(issues: Array<{ field: string; message: string }>) {
	return {
		status: issues.length > 0 ? ('invalid' as const) : ('valid' as const),
		errors: issues,
		warnings: [] as Array<{ field: string; message: string }>,
	};
}

function draftSummary(id: string, name: string, updatedAt: number, issues: Array<{ field: string; message: string }>) {
	return { id, name, updated_at: updatedAt, validation: draftValidation(issues) };
}

function draftDetail(
	id: string,
	name: string,
	updatedAt: number,
	issues: Array<{ field: string; message: string }>,
	definition: Record<string, unknown>,
) {
	return { ...draftSummary(id, name, updatedAt, issues), definition };
}

function promotionDoc() {
	return {
		warnings: [],
		impact: {
			resource_kind: 'sub_workflow',
			resource_id: '',
			dependents: [],
			error_count: 0,
			warning_count: 0,
			pass_count: 0,
		},
	};
}

export function registerDefinitions(router: MockRouter): void {
	// ---------- template definitions (node / trigger) ----------
	// Both kinds share one endpoint shape; the store is keyed by kind so the
	// preview keeps edits for the session without a second route tree.
	const templateStore: Record<'node' | 'trigger', TemplateRecord[]> = {
		node: structuredClone(nodeTemplateRecords),
		trigger: structuredClone(triggerTemplateRecords),
	};
	const draftStore: Record<'node' | 'trigger', TemplateDraftRecord[]> = {
		node: structuredClone(templateDraftRecords.node),
		trigger: structuredClone(templateDraftRecords.trigger),
	};
	const versionStore: Record<
		'node' | 'trigger',
		Record<string, typeof templateVersionRecords.node>
	> = {
		node: {},
		trigger: {},
	};
	const lockStore = new Map<string, { owner_id: string; owner_name: string; expires_at: number }>();
	let templateSeq = 0;
	let usageSeq = 0;

	function listDrafts(kind: 'node' | 'trigger', definitionId?: string) {
		const rows = draftStore[kind];
		if (!definitionId) return rows;
		return rows.filter((draft) => draft.definition_id === definitionId);
	}

	function findTemplate(kind: 'node' | 'trigger', id: string): TemplateRecord | undefined {
		return templateStore[kind].find((entry) => entry.id === id);
	}

	// Drafts must register before the `{id}` detail patterns: `drafts` is a
	// literal second segment and would otherwise be captured as an id.
	for (const kind of ['node', 'trigger'] as const) {
		router.on('GET', `/api/v1/templates/${kind}/drafts`, (_p, query) => {
			const definitionId =
				typeof query.definition_id === 'string' && query.definition_id
					? query.definition_id
					: undefined;
			return listDrafts(kind, definitionId).map((draft) =>
				draftSummary(draft.id, draft.name, draft.updated_at, draft.issues),
			);
		});
		router.on('GET', `/api/v1/templates/${kind}/drafts/{id}`, (params) => {
			const draft =
				draftStore[kind].find((entry) => entry.id === params.id) ?? draftStore[kind][0];
			return draftDetail(draft.id, draft.name, draft.updated_at, draft.issues, draft.definition);
		});
		router.on('GET', `/api/v1/templates/${kind}/drafts/{id}/validate`, (params) => {
			const draft = draftStore[kind].find((entry) => entry.id === params.id);
			return draftValidation(draft?.issues ?? []);
		});
		router.on('POST', `/api/v1/templates/${kind}/drafts`, (_p, _q, body) => {
			const row = (body ?? {}) as Record<string, unknown>;
			const id =
				typeof row.id === 'string' && row.id ? row.id : `draft-${kind}-${(templateSeq += 1)}`;
			const next: TemplateDraftRecord = {
				id,
				name: typeof row.name === 'string' ? row.name : id,
				definition_id: typeof row.definition_id === 'string' ? row.definition_id : '',
				updated_at: FIXTURE_EPOCH,
				definition: row,
				issues: [],
			};
			const index = draftStore[kind].findIndex((draft) => draft.id === id);
			if (index >= 0) draftStore[kind][index] = next;
			else draftStore[kind].push(next);
			return id;
		});
		router.on('POST', `/api/v1/templates/${kind}/drafts/{id}/promote`, (params) => {
			const draft = draftStore[kind].find((entry) => entry.id === params.id);
			if (draft) {
				const existing = findTemplate(kind, draft.definition_id);
				if (existing) existing.definition = draft.definition;
			}
			return promotionDoc();
		});
		router.on('DELETE', `/api/v1/templates/${kind}/drafts/{id}`, (params) => {
			const rows = draftStore[kind];
			const index = rows.findIndex((draft) => draft.id === params.id);
			if (index >= 0) rows.splice(index, 1);
			return true;
		});

		router.on('GET', `/api/v1/templates/${kind}/{id}/versions`, (params) => {
			const rows = versionStore[kind][params.id] ?? templateVersionRecords[kind];
			return rows.map((row, index) => ({
				label: row.version,
				snapshot_created_at: row.created_at,
				content_hash: null,
				name: row.name,
				author: row.metadata?.author ?? '',
				snapshot_kind: 'release',
				reason: 'manual',
				is_current: index === 0,
			}));
		});
		router.on('GET', `/api/v1/templates/${kind}/{id}/versions/{version}`, (params) => {
			const rows = versionStore[kind][params.id] ?? templateVersionRecords[kind];
			return rows.find((row) => row.version === params.version) ?? rows[0];
		});
		router.on('POST', `/api/v1/templates/${kind}/{id}/rollback`, () => ({}));

		router.on('GET', `/api/v1/templates/${kind}/{id}/lock`, (params) => {
			return lockStore.get(`${kind}:${params.id}`) ?? null;
		});
		router.on('POST', `/api/v1/templates/${kind}/{id}/lock/acquire`, (params, _q, body) => {
			const holder = lockHolder(body);
			lockStore.set(`${kind}:${params.id}`, holder);
			return holder;
		});
		router.on('POST', `/api/v1/templates/${kind}/{id}/lock/heartbeat`, (_p, _q, body) =>
			lockHolder(body),
		);
		router.on('POST', `/api/v1/templates/${kind}/{id}/lock/release`, (params) => {
			lockStore.delete(`${kind}:${params.id}`);
			return null;
		});

		router.on('GET', `/api/v1/templates/${kind}`, (_p, query) =>
			pageView(templateStore[kind], +(query.limit ?? 50), +(query.offset ?? 0)),
		);
		router.on('GET', `/api/v1/templates/${kind}/{id}`, (params) => {
			return findTemplate(kind, params.id) ?? camelToSnakeDeep(templateStore[kind][0]);
		});
		router.on('POST', `/api/v1/templates/${kind}`, (_p, _q, body) => {
			const row = (body ?? {}) as Record<string, unknown>;
			const id =
				typeof row.id === 'string' && row.id ? row.id : `tpl-${kind}-${(templateSeq += 1)}`;
			const next: TemplateRecord = {
				id,
				name: typeof row.name === 'string' ? row.name : id,
				kind,
				category: typeof row.category === 'string' ? row.category : '',
				description: typeof row.description === 'string' ? row.description : '',
				usage_count: 0,
				tags: Array.isArray(row.tags) ? (row.tags as string[]) : [],
				enabled: row.enabled !== false,
				is_public: row.is_public !== false,
				is_system: row.is_system === true,
				updated_at: FIXTURE_EPOCH,
				definition: row,
			};
			const index = templateStore[kind].findIndex((entry) => entry.id === id);
			if (index >= 0) templateStore[kind][index] = next;
			else templateStore[kind].push(next);
			versionStore[kind][id] = [
				{
					version: '1.0.0',
					name: next.name,
					created_at: FIXTURE_EPOCH,
					metadata: { author: 'preview' },
					definition: next.definition,
				},
				...(versionStore[kind][id] ?? []),
			];
			return id;
		});
		router.on('PUT', `/api/v1/templates/${kind}/{id}`, (params, _q, body) => {
			const existing = findTemplate(kind, params.id);
			if (existing) {
				existing.definition = (body ?? {}) as Record<string, unknown>;
			}
			return params.id;
		});
		router.on('DELETE', `/api/v1/templates/${kind}/{id}`, (params) => {
			const rows = templateStore[kind];
			const index = rows.findIndex((entry) => entry.id === params.id);
			if (index >= 0) rows.splice(index, 1);
			return true;
		});
		router.on('POST', `/api/v1/templates/${kind}/validate`, () => ({}));
	}

	router.on('POST', '/api/v1/templates/library/{id}/usage', () => (usageSeq += 1));

	// ---------- agent definitions (CRUD + dry-run validate) ----------
	router.on('POST', '/api/v1/agent-definitions', (_p, _q, body) => {
		const row = (body ?? {}) as { id?: unknown };
		return typeof row.id === 'string' && row.id ? row.id : `agent-${(templateSeq += 1)}`;
	});
	router.on('PUT', '/api/v1/agent-definitions/{id}', (params) => params.id);
	router.on('DELETE', '/api/v1/agent-definitions/{id}', () => true);
	router.on('POST', '/api/v1/agents/validate', () => ({}));

	// ---------- workflow drafts ----------
	// A definition id narrows the list to the drafts of that definition: the
	// draft filed under the definition itself and the one the canvas editor
	// writes for it.
	router.on('GET', '/api/v1/workflows/drafts', (_p, query) => {
		const definitionId = query.definition_id;
		const rows =
			typeof definitionId !== 'string' || definitionId === ''
				? [WORKFLOW_DRAFT]
				: [WORKFLOW_DRAFT].filter(
						(draft) => draft.id === definitionId || draft.id === `${definitionId}-canvas`,
					);
		return rows.map((draft) =>
			draftSummary(draft.id, draft.name, draft.updated_at, [{ field: 'nodes', message: 'Draft has no end node' }]),
		);
	});
	const workflowDraftIssues = [{ field: 'nodes', message: 'Draft has no end node' }];
	router.on('GET', '/api/v1/workflows/drafts/{id}', (params) =>
		params.id === WORKFLOW_DRAFT.id
			? draftDetail(
					WORKFLOW_DRAFT.id,
					WORKFLOW_DRAFT.name,
					WORKFLOW_DRAFT.updated_at,
					workflowDraftIssues,
					WORKFLOW_DRAFT,
				)
			: draftDetail(params.id ?? '', params.id ?? '', WORKFLOW_DRAFT.updated_at, [], WORKFLOW_DRAFT),
	);
	router.on('GET', '/api/v1/workflows/drafts/{id}/validate', (params) =>
		params.id === WORKFLOW_DRAFT.id ? draftValidation(workflowDraftIssues) : draftValidation([]),
	);
	router.on('POST', '/api/v1/workflows/drafts', (_p, _q, body) => {
		const row = (body ?? {}) as { id?: unknown };
		return typeof row.id === 'string' ? row.id : WORKFLOW_DRAFT.id;
	});
	router.on('POST', '/api/v1/workflows/drafts/{id}/promote', () => promotionDoc());
	router.on('POST', '/api/v1/workflows/drafts/promote-all', () => [
		{ id: WORKFLOW_DRAFT.id, ok: true, report: promotionDoc().impact },
	]);
	router.on('DELETE', '/api/v1/workflows/drafts/{id}', () => true);
	router.on('POST', '/api/v1/workflows/{id}/rollback', () => ({}));

	// ---------- agent drafts ----------
	router.on('GET', '/api/v1/agents/drafts', (_p, query) => {
		const definitionId = query.definition_id;
		const rows =
			typeof definitionId !== 'string' || definitionId === ''
				? [AGENT_DRAFT]
				: [AGENT_DRAFT].filter((draft) => draft.id === definitionId);
		return rows.map((draft) => draftSummary(draft.id, draft.name, draft.updated_at, []));
	});
	router.on('GET', '/api/v1/agents/drafts/{id}', () =>
		draftDetail(AGENT_DRAFT.id, AGENT_DRAFT.name, AGENT_DRAFT.updated_at, [], AGENT_DRAFT),
	);
	router.on('GET', '/api/v1/agents/drafts/{id}/validate', () => draftValidation([]));
	router.on('POST', '/api/v1/agents/drafts', (_p, _q, body) => {
		const row = (body ?? {}) as { id?: unknown };
		return typeof row.id === 'string' ? row.id : AGENT_DRAFT.id;
	});
	router.on('POST', '/api/v1/agents/drafts/{id}/promote', () => promotionDoc());
	router.on('DELETE', '/api/v1/agents/drafts/{id}', () => true);

	// ---------- agent versions ----------
	router.on('GET', '/api/v1/agent-definitions/{id}/versions', () =>
		AGENT_VERSIONS.map((row, index) => ({
			label: row.version,
			snapshot_created_at: row.updated_at,
			content_hash: null,
			name: row.name,
			author: '',
			snapshot_kind: 'release',
			reason: 'manual',
			is_current: index === 0,
		})),
	);
	router.on('GET', '/api/v1/agent-definitions/{id}/versions/{version}', () =>
		camelToSnakeDeep(AGENT_VERSIONS[0]),
	);
	router.on('POST', '/api/v1/agent-definitions/{id}/rollback', () => ({}));

	// ---------- agent edit lock ----------
	// Preview has no concurrent editors, so the lease is always free until
	// this session takes it.
	router.on('GET', '/api/v1/agents/{id}/lock', () => null);
	router.on('POST', '/api/v1/agents/{id}/lock/acquire', (_p, _q, body) => lockHolder(body));
	router.on('POST', '/api/v1/agents/{id}/lock/heartbeat', (_p, _q, body) => lockHolder(body));
	router.on('POST', '/api/v1/agents/{id}/lock/release', () => null);

	// ---------- lifecycle, dependency and LSP trust preview defaults ----------
	for (const path of [
		'/api/v1/workflows/{id}/lifecycle',
		'/api/v1/agents/{id}/lifecycle',
		'/api/v1/templates/node/{id}/lifecycle',
		'/api/v1/templates/trigger/{id}/lifecycle',
	]) {
		router.on('GET', path, () => 'formal');
	}
	router.on('GET', '/api/v1/dependencies/dependents', () => []);
	router.on('GET', '/api/v1/dependencies/impact', () => ({
		resource_kind: 'workflow',
		resource_id: 'preview',
		dependents: [],
		error_count: 0,
		warning_count: 0,
		pass_count: 0,
	}));
	router.on('POST', '/api/v1/lsp/trust', () => ({}));
}
