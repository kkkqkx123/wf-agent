import { client } from '#lib/api/client';
import { call, requireData } from '#lib/api/envelope';
import { ApiHttpError } from '#lib/api/envelope';
import type { GovernanceFlag, Template, TemplateKind } from '#lib/types/models';
import { describeCoordinate } from '#lib/services/template-coordinate';
import { showImpactToast, toPromoteReport } from '#lib/services/dependencies';
import {
	exportDefinitionConfig,
	writeHeaders,
	type DefinitionWriteGuard,
} from '#lib/services/definitions';

interface TemplateDto {
	id?: string;
	name?: string;
	kind?: string;
	category?: string | null;
	description?: string | null;
	usage_count?: number;
	tags?: string[] | null;
	author?: string | null;
	enabled?: boolean;
	is_public?: boolean;
	is_system?: boolean;
	is_published?: boolean;
}

const KINDS: readonly TemplateKind[] = ['node', 'trigger', 'agent', 'workflow'];

/** Built-in main agent every conversation falls back to. */
export const DEFAULT_AGENT_ID = '@standard/main';

/**
 * Whether a template may be used directly from a selector: not a system
 * fixture, not disabled, not private. Mirrors the composition boundary's
 * runnable gate on the server, which enforces the same rule for every kind.
 */
export function isRunnableTemplate(template: {
	enabled?: GovernanceFlag;
	isPublic?: GovernanceFlag;
	isSystem?: GovernanceFlag;
}): boolean {
	if (template.isSystem) return false;
	if (template.enabled === false || template.isPublic === false) return false;
	return true;
}

function normalizeKind(raw: unknown): TemplateKind | undefined {
	if (typeof raw !== 'string') return undefined;
	const lower = raw.toLowerCase();
	return KINDS.find((kind) => kind === lower);
}

function toTemplate(d: TemplateDto, fallbackKind: TemplateKind): Template {
	return {
		id: d.id ?? d.name ?? '',
		name: d.name ?? '',
		kind: normalizeKind(d.kind) ?? fallbackKind,
		category: d.category ?? '',
		description: d.description ?? '',
		usage: d.usage_count ?? 0,
		featured: false,
		tags: d.tags ?? [],
		enabled: d.enabled,
		isPublic: d.is_public,
		isSystem: d.is_system,
		published: d.is_published,
		author: d.author ?? null,
	};
}

/**
 * Browse the template library. The unified library surface covers all four
 * kinds, so every browse goes through one request.
 */
export async function listTemplates(params: { kind: 'all' | TemplateKind }): Promise<Template[]> {
	const { kind } = params;
	const data = await call<unknown>(
		client.GET('/api/v1/templates/library', {
			params: { query: kind === 'all' ? {} : { kind } },
		}),
	);
	requireData(data, `Template library (${kind})`);
	return (Array.isArray(data) ? (data as TemplateDto[]) : []).map((d) =>
		toTemplate(d, normalizeKind(d.kind) ?? (kind === 'all' ? 'workflow' : kind)),
	);
}

/** Public and enabled templates, most used first. */
export async function listFeaturedTemplates(): Promise<Template[]> {
	const data = await call<unknown>(client.GET('/api/v1/templates/library/featured'));
	requireData(data, 'Featured templates');
	return (Array.isArray(data) ? (data as TemplateDto[]) : []).map((d) => toTemplate(d, 'workflow'));
}

/**
 * Copy a template into a new entry through the server, returning the new id.
 * Same-library clone: the server assigns a new id and records the source
 * template as the derivation source, so the new entry links back without
 * remark-style lineage.
 */
export async function cloneTemplate(
	id: string,
	kind: TemplateKind,
	newName: string,
): Promise<string> {
	const data = await call<{ id?: unknown }>(
		client.POST('/api/v1/templates/library/{id}/clone', {
			params: { path: { id } },
			body: { kind, new_name: newName },
		}),
	);
	const newId = typeof data?.id === 'string' ? data.id : '';
	if (!newId) throw new Error('Clone returned no id');
	return newId;
}

/**
 * Publish a workflow definition. The published mark is written
 * to the stored definition, so it stays published across a restart.
 */
export async function publishWorkflowTemplate(
	id: string,
	guard: DefinitionWriteGuard,
): Promise<void> {
	await call<string>(
		client.POST('/api/v1/workflows/{id}/publish', {
			params: { path: { id } },
			headers: writeHeaders(guard),
		}),
	);
}

/**
 * Remove the published mark from a workflow definition. The definition
 * itself stays where it is and keeps running.
 */
export async function unpublishWorkflowTemplate(
	id: string,
	guard: DefinitionWriteGuard,
): Promise<void> {
	await call<string>(
		client.POST('/api/v1/workflows/{id}/unpublish', {
			params: { path: { id } },
			headers: writeHeaders(guard),
		}),
	);
}

/**
 * Explicit usage ping for one template. Callers fire it after a clone,
 * derive-as-workflow, or export download; repeated calls each count once.
 */
export async function recordTemplateUsage(id: string): Promise<number> {
	const data = await call<number>(
		client.POST('/api/v1/templates/library/{id}/usage', {
			params: { path: { id } },
		}),
	);
	return typeof data === 'number' ? data : 0;
}

export interface TemplateDetail {
	template: Template;
	raw: unknown;
	definitionJson: string;
	version: string | null;
	revision: number;
}

function definitionRevision(raw: unknown): number {
	if (!raw || typeof raw !== 'object') return 0;
	const record = raw as Record<string, unknown>;
	if (typeof record.revision === 'number') return record.revision;
	const definition = record.definition;
	if (definition && typeof definition === 'object') {
		const nested = (definition as Record<string, unknown>).revision;
		if (typeof nested === 'number') return nested;
	}
	return 0;
}

/** Full template entry plus a pretty-printed definition for preview/edit.
 *
 * Agent entries come from the agent definition surface as composed
 * views; workflow entries come from the workflow surface as bare
 * definitions and are normalised here. */
export async function getTemplateDetail(id: string, kind: TemplateKind): Promise<TemplateDetail> {
	let raw: unknown;
	if (kind === 'node') {
		raw = await call<unknown>(
			client.GET('/api/v1/templates/node/{id}', { params: { path: { id } } }),
		);
	} else if (kind === 'trigger') {
		raw = await call<unknown>(
			client.GET('/api/v1/templates/trigger/{id}', {
				params: { path: { id } },
			}),
		);
	} else if (kind === 'agent') {
		raw = await call<unknown>(
			client.GET('/api/v1/agent-definitions/{id}', {
				params: { path: { id } },
			}),
		);
	} else {
		raw = await call<unknown>(client.GET('/api/v1/workflows/{id}', { params: { path: { id } } }));
	}
	requireData(raw, `Template ${describeCoordinate({ kind, id })}`);
	if (kind === 'workflow') {
		return workflowDefinitionDetail(id, raw);
	}
	const record = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
	const definition = record.definition ?? raw;
	return {
		template: toTemplate(
			{
				id: typeof record.id === 'string' ? record.id : id,
				name: typeof record.name === 'string' ? record.name : id,
				kind,
				category: typeof record.category === 'string' ? record.category : null,
				description: typeof record.description === 'string' ? record.description : null,
				tags: Array.isArray(record.tags) ? (record.tags as string[]) : null,
				enabled: typeof record.enabled === 'boolean' ? record.enabled : undefined,
				is_public: typeof record.is_public === 'boolean' ? record.is_public : undefined,
				is_system: typeof record.is_system === 'boolean' ? record.is_system : undefined,
				is_published: typeof record.is_published === 'boolean' ? record.is_published : undefined,
			},
			kind,
		),
		raw,
		definitionJson: JSON.stringify(definition ?? null, null, 2),
		version:
			definition && typeof definition === 'object'
				? typeof (definition as Record<string, unknown>).version === 'string'
					? ((definition as Record<string, unknown>).version as string)
					: null
				: null,
		revision: definitionRevision(raw),
	};
}

/** A workflow definition normalised to the template shape the detail views
 * consume. Library facts travel in the definition metadata, so the
 * composed view is rebuilt here instead of fetched. */
function workflowDefinitionDetail(id: string, raw: unknown): TemplateDetail {
	const record = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>;
	const metadata =
		record.metadata && typeof record.metadata === 'object'
			? (record.metadata as Record<string, unknown>)
			: {};
	const tags = Array.isArray(metadata.tags) ? (metadata.tags as string[]) : [];
	const template: Template = {
		id: typeof record.id === 'string' ? record.id : id,
		name: typeof record.name === 'string' ? record.name : id,
		kind: 'workflow',
		category: typeof metadata.category === 'string' ? metadata.category : '',
		description: typeof record.description === 'string' ? record.description : '',
		usage: 0,
		featured: false,
		tags,
		enabled: undefined,
		isPublic: typeof metadata.is_public === 'boolean' ? metadata.is_public : undefined,
		isSystem: typeof metadata.is_system === 'boolean' ? metadata.is_system : undefined,
		published: typeof metadata.published === 'boolean' ? metadata.published : undefined,
		author: typeof metadata.author === 'string' ? metadata.author : null,
	};
	return {
		template,
		raw,
		definitionJson: JSON.stringify(raw ?? null, null, 2),
		version: typeof record.version === 'string' && record.version ? record.version : null,
		revision: definitionRevision(raw),
	};
}

/**
 * Save a template entry. Node and trigger kinds upsert through their own
 * routes; the agent kind writes through the agent definition surface.
 * Workflow saves go through the workflow service, which splits create and
 * replace; the workflow branch here maps a template-shaped payload onto
 * those definition endpoints for callers that only know templates.
 * Update failures surface directly without rollback.
 */
/** Parse the shared write impact report and surface its downstream summary. */
function savedTemplateId(
	saved: unknown,
	kind: TemplateKind,
	fallback: string | null,
): string {
	const report = toPromoteReport(saved);
	showImpactToast(report);
	const result = report.resourceId || fallback || '';
	if (!result) throw new Error(`Template save returned no id for ${kind}`);
	return result;
}

export async function saveTemplate(
	kind: TemplateKind,
	id: string | null,
	raw: unknown,
	guard: DefinitionWriteGuard | null = null,
): Promise<string> {
	const body = raw as Record<string, unknown>;
	if (id !== null && !guard) throw new Error('Updating a template requires an editing lease');
	const headers = writeHeaders(guard);
	if (kind === 'node') {
		const saved = id
			? await call<unknown>(
					client.PUT('/api/v1/templates/node/{id}', {
						params: { path: { id } },
						body,
						headers,
					}),
				)
			: await call<unknown>(client.POST('/api/v1/templates/node', { body }));
		return savedTemplateId(saved, kind, id);
	}
	if (kind === 'trigger') {
		const saved = id
			? await call<unknown>(
					client.PUT('/api/v1/templates/trigger/{id}', {
						params: { path: { id } },
						body,
						headers,
					}),
				)
			: await call<unknown>(client.POST('/api/v1/templates/trigger', { body }));
		return savedTemplateId(saved, kind, id);
	}
	if (id === null) {
		return registerLibraryTemplate(kind, body);
	}
	const saved =
		kind === 'agent'
			? await call<unknown>(
					client.PUT('/api/v1/agent-definitions/{id}', {
						params: { path: { id } },
						body,
						headers,
					}),
				)
			: await call<unknown>(
					client.PUT('/api/v1/workflows/{id}', {
						params: { path: { id } },
						body: (body.definition ?? body) as Record<string, unknown>,
						headers,
					}),
				);
	return savedTemplateId(saved, kind, id);
}

async function registerLibraryTemplate(
	kind: 'agent' | 'workflow',
	body: Record<string, unknown>,
): Promise<string> {
	const saved =
		kind === 'agent'
			? await call<unknown>(client.POST('/api/v1/agent-definitions', { body }))
			: await call<unknown>(
					client.POST('/api/v1/workflows', {
						body: { ...(body.definition ?? body), id: body.id ?? undefined } as Record<
							string,
							unknown
						>,
					}),
				);
	return savedTemplateId(saved, kind, null);
}

async function deleteLibraryTemplate(
	kind: 'agent' | 'workflow',
	id: string,
	guard: DefinitionWriteGuard,
): Promise<void> {
	const headers = writeHeaders(guard);
	if (kind === 'agent') {
		await call<unknown>(
			client.DELETE('/api/v1/agent-definitions/{id}', {
				params: { path: { id } },
				headers,
			}),
		);
		return;
	}
	await call<unknown>(
		client.DELETE('/api/v1/workflows/{id}', {
			params: { path: { id } },
			headers,
		}),
	);
}

/** Delete a template entry. */
export async function deleteTemplate(
	kind: TemplateKind,
	id: string,
	guard: DefinitionWriteGuard,
): Promise<void> {
	const headers = writeHeaders(guard);
	if (kind === 'node') {
		await call<unknown>(
			client.DELETE('/api/v1/templates/node/{id}', {
				params: { path: { id } },
				headers,
			}),
		);
		return;
	}
	if (kind === 'trigger') {
		await call<unknown>(
			client.DELETE('/api/v1/templates/trigger/{id}', {
				params: { path: { id } },
				headers,
			}),
		);
		return;
	}
	await deleteLibraryTemplate(kind, id, guard);
}

/** Export a portable config envelope as a JSON file download. */
export async function exportTemplate(
	kind: TemplateKind,
	id: string,
	source: 'formal' | 'draft' = 'formal',
): Promise<void> {
	const envelope = await exportDefinitionConfig(kind, id, source);
	const blob = new Blob([JSON.stringify(envelope, null, 2)], {
		type: 'application/json',
	});
	const url = URL.createObjectURL(blob);
	const link = document.createElement('a');
	link.href = url;
	link.download = `${kind}-${id}${source === 'draft' ? '-draft' : ''}.json`;
	document.body.appendChild(link);
	link.click();
	link.remove();
	URL.revokeObjectURL(url);
}

/**
 * Publish an agent definition. The published mark is written to the
 * stored definition, so it stays published across a restart.
 */
export async function publishAgentTemplate(id: string, guard: DefinitionWriteGuard): Promise<void> {
	await call<string>(
		client.POST('/api/v1/agent-definitions/{id}/publish', {
			params: { path: { id } },
			headers: writeHeaders(guard),
		}),
	);
}

/**
 * Remove the published mark from an agent definition. The definition
 * itself stays where it is and keeps running.
 */
export async function unpublishAgentTemplate(
	id: string,
	guard: DefinitionWriteGuard,
): Promise<void> {
	await call<string>(
		client.POST('/api/v1/agent-definitions/{id}/unpublish', {
			params: { path: { id } },
			headers: writeHeaders(guard),
		}),
	);
}

export function isHttpError(e: unknown): e is ApiHttpError {
	return e instanceof ApiHttpError;
}
