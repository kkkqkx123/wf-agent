/** Definition-domain services shared by every editable definition kind.
 *
 * A draft is an unpublished definition under edit, a version is a snapshot
 * of a formal definition and a lock is the single-writer guard on editing
 * one. All three exist for every editable kind, and the kind decides which
 * endpoint answers. The kind is never guessed: an unknown kind is an error.
 */
import { client } from '#lib/api/client';
import { call, requireData } from '#lib/api/envelope';
import { diffTopology } from '#lib/graph/execution-projection';
import type { components } from '#lib/api/schema';
import type {
	DefinitionDraft,
	DefinitionIssue,
	DefinitionKind,
	DefinitionValidation,
	DefinitionValidationStatus,
	DefinitionVersion,
	DependentImpact,
} from '#lib/types/models';

type LockView = components['schemas']['LockView'];
interface IssueDoc {
	field: string;
	message: string;
}

interface DraftValidationDoc {
	status: DefinitionValidationStatus | null;
	errors?: IssueDoc[];
	warnings?: IssueDoc[];
	message?: string | null;
}

interface DraftSummaryDoc {
	id: string;
	name: string;
	updated_at: number;
	validation: DraftValidationDoc;
}

interface DraftDetailDoc extends DraftSummaryDoc {
	definition: unknown;
}

type LifecycleStatusDoc = 'draft' | 'formal' | 'expired';

interface DependentImpactRowDoc {
	dependent_kind: string;
	workflow_id: string;
	workflow_name: string;
	node_id: string;
	field: string;
	level: string;
	errors?: string[];
	warnings?: string[];
}

interface PromoteReportDoc {
	dependents?: DependentImpactRowDoc[];
	error_count?: number;
	warning_count?: number;
	pass_count?: number;
}

interface PromotionDoc {
	warnings?: IssueDoc[];
	impact?: PromoteReportDoc | null;
}
type ConfigEnvelopeDoc = components['schemas']['ConfigEnvelopeDoc'];
type ImportConfigRequestDoc = components['schemas']['ImportConfigRequestDoc'];
type ImportPreviewDoc = components['schemas']['ImportPreviewDoc'];
type ImportResultDoc = components['schemas']['ImportResultDoc'];

interface DiffNodeDto {
	id?: unknown;
}

interface DiffEdgeDto {
	id?: unknown;
	source_node_id?: unknown;
	target_node_id?: unknown;
}

/** What a promotion produced. */
export interface DefinitionPromotion {
	/** Issues the formal save raised without rejecting it. */
	warnings: DefinitionIssue[];
	/** The definitions referencing the promoted one, and the level each
	 * reached after revalidation. */
	dependents: DependentImpact[];
	errorCount: number;
	warningCount: number;
	passCount: number;
}

/** The editing lease on one definition. */
export interface DefinitionLock {
	ownerId: string;
	ownerName: string;
	expiresAt: number;
	/** Server-issued token; only present in the acquire/heartbeat response. */
	leaseId: string | null;
}

/** Explicit write credential for guarded definition mutations. */
export interface DefinitionWriteGuard {
	leaseId: string;
	revision: number;
}

export function leaseHeaders(guard?: DefinitionWriteGuard | null): Record<string, string> | undefined {
	if (!guard) return undefined;
	return { 'X-WF-Edit-Lease': guard.leaseId };
}

export function writeHeaders(guard?: DefinitionWriteGuard | null): Record<string, string> | undefined {
	if (!guard) return undefined;
	return {
		'X-WF-Edit-Lease': guard.leaseId,
		'If-Match': `"${guard.revision}"`,
	};
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null;
}

function toIso(value: unknown): string {
	if (typeof value === 'number') return new Date(value).toISOString();
	if (typeof value === 'string' && value) return value;
	return '';
}

function toLock(value: LockView | null): DefinitionLock | null {
	if (!value) return null;
	if (typeof value.owner_id !== 'string' || !value.owner_id) return null;
	return {
		ownerId: value.owner_id,
		ownerName: value.owner_name,
		expiresAt: value.expires_at,
		leaseId: typeof value.lease_id === 'string' ? value.lease_id : null,
	};
}

// ── endpoint shape ─────────────────────────────────────────────
// Every editable kind answers the same lock/draft/validate/promote shape;
// only the path prefix differs. Call sites branch on kind with literal
// paths so the typed client keeps checking them.

// ── drafts ───────────────────────────────────────────────────────

function fromIssueDoc(doc: { field: string; message: string }): DefinitionIssue {
	return { field: doc.field, message: doc.message };
}

function toValidation(doc: DraftValidationDoc): DefinitionValidation {
	const status = (doc.status ?? 'unavailable') as DefinitionValidationStatus;
	const errors = (doc.errors ?? []).map(fromIssueDoc);
	const warnings = (doc.warnings ?? []).map(fromIssueDoc);
	return {
		status,
		valid: status === 'valid',
		errors,
		warnings,
		issues: [...errors, ...warnings],
		message: doc.message ?? undefined,
	};
}

function toDraftFromSummary(kind: DefinitionKind, summary: DraftSummaryDoc): DefinitionDraft {
	const validation = toValidation(summary.validation);
	return {
		kind,
		id: summary.id,
		name: summary.name || summary.id,
		updatedAt: toIso(summary.updated_at),
		valid: validation.valid,
		status: validation.status,
		errors: validation.errors,
		warnings: validation.warnings,
		issues: validation.issues,
	};
}

function toDraftFromDetail(kind: DefinitionKind, detail: DraftDetailDoc): DefinitionDraft {
	const validation = toValidation(detail.validation);
	return {
		kind,
		id: detail.id,
		name: detail.name || detail.id,
		updatedAt: toIso(detail.updated_at),
		valid: validation.valid,
		status: validation.status,
		errors: validation.errors,
		warnings: validation.warnings,
		issues: validation.issues,
		definition: isRecord(detail.definition) ? detail.definition : {},
	};
}

/**
 * The drafts of one definition kind, each with its aggregated validation
 * attached. One request per kind: the server validates each draft once and
 * keeps invalid drafts in the list with their blocking errors.
 */
export async function listDefinitionDrafts(
	kind: DefinitionKind,
	definitionId?: string,
): Promise<DefinitionDraft[]> {
	const query = definitionId === undefined ? {} : { definition_id: definitionId };
	let data: DraftSummaryDoc[];
	if (kind === 'workflow') {
		data = await call<DraftSummaryDoc[]>(
			client.GET('/api/v1/workflows/drafts', { params: { query } }),
		);
	} else if (kind === 'agent') {
		data = await call<DraftSummaryDoc[]>(
			client.GET('/api/v1/agents/drafts', { params: { query } }),
		);
	} else if (kind === 'node') {
		data = await call<DraftSummaryDoc[]>(
			client.GET('/api/v1/templates/node/drafts', { params: { query } }),
		);
	} else {
		data = await call<DraftSummaryDoc[]>(
			client.GET('/api/v1/templates/trigger/drafts', {
				params: { query },
			}),
		);
	}
	return (data ?? []).map((summary) => toDraftFromSummary(kind, summary));
}

/** One draft with its definition document and validation in a single request. */
export async function getDefinitionDraft(
	kind: DefinitionKind,
	id: string,
): Promise<DefinitionDraft> {
	let data: DraftDetailDoc;
	if (kind === 'workflow') {
		data = await call<DraftDetailDoc>(
			client.GET('/api/v1/workflows/drafts/{id}', {
				params: { path: { id } },
			}),
		);
	} else if (kind === 'agent') {
		data = await call<DraftDetailDoc>(
			client.GET('/api/v1/agents/drafts/{id}', {
				params: { path: { id } },
			}),
		);
	} else if (kind === 'node') {
		data = await call<DraftDetailDoc>(
			client.GET('/api/v1/templates/node/drafts/{id}', {
				params: { path: { id } },
			}),
		);
	} else {
		data = await call<DraftDetailDoc>(
			client.GET('/api/v1/templates/trigger/drafts/{id}', {
				params: { path: { id } },
			}),
		);
	}
	return toDraftFromDetail(kind, requireData(data, `Draft ${id} missing`));
}

/** Store a draft. The payload is the definition as its kind stores it. */
export async function saveDefinitionDraft(
	kind: DefinitionKind,
	definition: Record<string, unknown>,
	guard?: DefinitionWriteGuard | null,
): Promise<string> {
	const id = String(definition.id ?? '');
	const headers = leaseHeaders(guard);
	let data: string | null;
	if (kind === 'workflow') {
		data = await call<string>(
			client.POST('/api/v1/workflows/drafts', { body: definition, headers }),
		);
	} else if (kind === 'agent') {
		data = await call<string>(client.POST('/api/v1/agents/drafts', { body: definition, headers }));
	} else if (kind === 'node') {
		data = await call<string>(
			client.POST('/api/v1/templates/node/drafts', { body: definition, headers }),
		);
	} else {
		data = await call<string>(
			client.POST('/api/v1/templates/trigger/drafts', {
				body: definition,
				headers,
			}),
		);
	}
	return data || id;
}

/** Delete a draft. */
export async function deleteDefinitionDraft(
	kind: DefinitionKind,
	id: string,
	guard?: DefinitionWriteGuard | null,
): Promise<void> {
	const headers = leaseHeaders(guard);
	if (kind === 'workflow') {
		await call<boolean>(
			client.DELETE('/api/v1/workflows/drafts/{id}', {
				params: { path: { id } },
				headers,
			}),
		);
		return;
	}
	if (kind === 'agent') {
		await call<boolean>(
			client.DELETE('/api/v1/agents/drafts/{id}', {
				params: { path: { id } },
				headers,
			}),
		);
		return;
	}
	if (kind === 'node') {
		await call<boolean>(
			client.DELETE('/api/v1/templates/node/drafts/{id}', {
				params: { path: { id } },
				headers,
			}),
		);
		return;
	}
	await call<boolean>(
		client.DELETE('/api/v1/templates/trigger/drafts/{id}', {
			params: { path: { id } },
			headers,
		}),
	);
}

/** Structured validation result of one draft; invalid drafts still return 200. */
export async function validateDefinitionDraft(
	kind: DefinitionKind,
	id: string,
): Promise<DefinitionValidation> {
	let data: DraftValidationDoc;
	if (kind === 'workflow') {
		data = await call<DraftValidationDoc>(
			client.GET('/api/v1/workflows/drafts/{id}/validate', {
				params: { path: { id } },
			}),
		);
	} else if (kind === 'agent') {
		data = await call<DraftValidationDoc>(
			client.GET('/api/v1/agents/drafts/{id}/validate', {
				params: { path: { id } },
			}),
		);
	} else if (kind === 'node') {
		data = await call<DraftValidationDoc>(
			client.GET('/api/v1/templates/node/drafts/{id}/validate', {
				params: { path: { id } },
			}),
		);
	} else {
		data = await call<DraftValidationDoc>(
			client.GET('/api/v1/templates/trigger/drafts/{id}/validate', {
				params: { path: { id } },
			}),
		);
	}
	return toValidation(requireData(data, `Validation for draft ${id} missing`));
}

/** Parse the uniform promotion response shared by every definition kind. */
function toPromotion(value: PromotionDoc): DefinitionPromotion {
	const impact = value.impact;
	const warnings = (value.warnings ?? []).map(fromIssueDoc);
	const dependents = (impact?.dependents ?? []).map((row) => ({
		dependentKind: row.dependent_kind,
		workflowId: row.workflow_id,
		workflowName: row.workflow_name,
		nodeId: row.node_id,
		field: row.field,
		level: row.level,
		errors: row.errors ?? [],
		warnings: row.warnings ?? [],
	}));
	return {
		warnings,
		dependents,
		errorCount: impact?.error_count ?? 0,
		warningCount: (impact?.warning_count ?? 0) + warnings.length,
		passCount: impact?.pass_count ?? 0,
	};
}

export async function promoteDefinitionDraft(
	kind: DefinitionKind,
	id: string,
	guard: DefinitionWriteGuard,
): Promise<DefinitionPromotion> {
	const headers = writeHeaders(guard);
	let data: PromotionDoc | null;
	if (kind === 'workflow') {
		data = await call<PromotionDoc | null>(
			client.POST('/api/v1/workflows/drafts/{id}/promote', {
				params: { path: { id } },
				headers,
			}),
		);
	} else if (kind === 'agent') {
		data = await call<PromotionDoc | null>(
			client.POST('/api/v1/agents/drafts/{id}/promote', {
				params: { path: { id } },
				headers,
			}),
		);
	} else if (kind === 'node') {
		data = await call<PromotionDoc | null>(
			client.POST('/api/v1/templates/node/drafts/{id}/promote', {
				params: { path: { id } },
				headers,
			}),
		);
	} else {
		data = await call<PromotionDoc | null>(
			client.POST('/api/v1/templates/trigger/drafts/{id}/promote', {
				params: { path: { id } },
				headers,
			}),
		);
	}
	return toPromotion(requireData(data, `Promotion report missing for draft ${id}`));
}

// ── lifecycle ────────────────────────────────────────────────────

/** Lifecycle state of a definition id: a draft shadows the formal row,
 * and an expired row was invalidated by an upstream dependency change. */
export type DefinitionLifecycle = 'draft' | 'formal' | 'expired';

/** The lifecycle state of one definition; null when none is reported. */
export async function getDefinitionLifecycle(
	kind: DefinitionKind,
	id: string,
): Promise<DefinitionLifecycle | null> {
	let data: LifecycleStatusDoc | null;
	if (kind === 'workflow') {
		data = await call<LifecycleStatusDoc | null>(
			client.GET('/api/v1/workflows/{id}/lifecycle', { params: { path: { id } } }),
		);
	} else if (kind === 'agent') {
		data = await call<LifecycleStatusDoc | null>(
			client.GET('/api/v1/agents/{id}/lifecycle', { params: { path: { id } } }),
		);
	} else if (kind === 'node') {
		data = await call<LifecycleStatusDoc | null>(
			client.GET('/api/v1/templates/node/{id}/lifecycle', { params: { path: { id } } }),
		);
	} else {
		data = await call<LifecycleStatusDoc | null>(
			client.GET('/api/v1/templates/trigger/{id}/lifecycle', { params: { path: { id } } }),
		);
	}
	return data === 'draft' || data === 'formal' || data === 'expired' ? data : null;
}

// ── versions ─────────────────────────────────────────────────────

/** The server lists snapshots newest-first as summaries carrying the
 * snapshot label; the label is the identity every other version
 * operation addresses, so a missing label is an error, never a guess. */
function toVersion(kind: DefinitionKind, value: unknown, index: number): DefinitionVersion {
	const row = isRecord(value) ? value : {};
	const label = typeof row.label === 'string' ? row.label : '';
	if (!label) throw new Error('Server returned a version summary without a label');
	return {
		kind,
		version: label,
		createdAt: toIso(row.snapshot_created_at),
		author: typeof row.author === 'string' ? row.author : '',
		note: typeof row.name === 'string' ? row.name : '',
		current: typeof row.is_current === 'boolean' ? row.is_current : index === 0,
		contentHash: typeof row.content_hash === 'string' ? row.content_hash : null,
		snapshotKind: row.snapshot_kind === 'automatic' ? 'automatic' : 'release',
		reason: typeof row.reason === 'string' ? row.reason : '',
	};
}

/** The saved versions of one formal definition. */
export async function listDefinitionVersions(
	kind: DefinitionKind,
	id: string,
): Promise<DefinitionVersion[]> {
	let data: unknown;
	if (kind === 'workflow') {
		data = await call<unknown>(
			client.GET('/api/v1/workflows/{id}/versions', {
				params: { path: { id } },
			}),
		);
	} else if (kind === 'agent') {
		data = await call<unknown>(
			client.GET('/api/v1/agent-definitions/{id}/versions', {
				params: { path: { id } },
			}),
		);
	} else if (kind === 'node') {
		data = await call<unknown>(
			client.GET('/api/v1/templates/node/{id}/versions', {
				params: { path: { id } },
			}),
		);
	} else {
		data = await call<unknown>(
			client.GET('/api/v1/templates/trigger/{id}/versions', {
				params: { path: { id } },
			}),
		);
	}
	const rows = Array.isArray(data) ? data : [];
	return rows.map((row, index) => toVersion(kind, row, index));
}

/** One saved version of one formal definition. */
export async function getDefinitionVersion(
	kind: DefinitionKind,
	id: string,
	version: string,
): Promise<Record<string, unknown>> {
	let data: unknown;
	if (kind === 'workflow') {
		data = await call<unknown>(
			client.GET('/api/v1/workflows/{id}/versions/{version}', {
				params: { path: { id, version } },
			}),
		);
	} else if (kind === 'agent') {
		data = await call<unknown>(
			client.GET('/api/v1/agent-definitions/{id}/versions/{version}', {
				params: { path: { id, version } },
			}),
		);
	} else if (kind === 'node') {
		data = await call<unknown>(
			client.GET('/api/v1/templates/node/{id}/versions/{version}', {
				params: { path: { id, version } },
			}),
		);
	} else {
		data = await call<unknown>(
			client.GET('/api/v1/templates/trigger/{id}/versions/{version}', {
				params: { path: { id, version } },
			}),
		);
	}
	const row = requireData(data, `Version ${version} missing for ${id}`);
	return isRecord(row) ? row : {};
}

/** Roll a formal definition back to one of its saved versions. */
export async function rollbackDefinition(
	kind: DefinitionKind,
	id: string,
	version: string,
	guard: DefinitionWriteGuard,
): Promise<void> {
	const headers = writeHeaders(guard);
	if (kind === 'workflow') {
		await call<unknown>(
			client.POST('/api/v1/workflows/{id}/rollback', {
				params: { path: { id } },
				body: { version },
				headers,
			}),
		);
		return;
	}
	if (kind === 'agent') {
		await call<unknown>(
			client.POST('/api/v1/agent-definitions/{id}/rollback', {
				params: { path: { id } },
				body: { version },
				headers,
			}),
		);
		return;
	}
	if (kind === 'node') {
		await call<unknown>(
			client.POST('/api/v1/templates/node/{id}/rollback', {
				params: { path: { id } },
				body: { version },
				headers,
			}),
		);
		return;
	}
	await call<unknown>(
		client.POST('/api/v1/templates/trigger/{id}/rollback', {
			params: { path: { id } },
			body: { version },
			headers,
		}),
	);
}

/** What changed between two saved versions. */
export interface DefinitionDiff {
	/** Nodes only the newer version has. */
	addedNodes: string[];
	/** Nodes only the older version has. */
	removedNodes: string[];
	/** Edges only the newer version has. */
	addedEdges: Array<{ source: string; target: string }>;
	/** Edges only the older version has. */
	removedEdges: Array<{ source: string; target: string }>;
	/** Definition fields whose value differs between the two versions. */
	changedFields: string[];
}

function versionDefinition(
	kind: DefinitionKind,
	value: Record<string, unknown>,
): Record<string, unknown> {
	if (kind === 'agent') {
		const inner = value.definition;
		return isRecord(inner) ? inner : value;
	}
	return value;
}

function changedTopLevelFields(
	before: Record<string, unknown>,
	after: Record<string, unknown>,
): string[] {
	const changed: string[] = [];
	const keys = new Set([...Object.keys(before), ...Object.keys(after)]);
	for (const key of keys) {
		if (key === 'version' || key === 'updated_at' || key === 'created_at') {
			continue;
		}
		const a = JSON.stringify(before[key] ?? null);
		const b = JSON.stringify(after[key] ?? null);
		if (a !== b) changed.push(key);
	}
	return changed.sort();
}

/**
 * The difference between two saved versions, computed client-side. A
 * workflow is compared by its graph, a definition without a graph by the
 * fields that changed. Nodes and edges present in both versions are
 * compared by content, so a config or condition edit shows up as a
 * changed `node.<id>` / `edge.<id>` entry instead of a bare `nodes` key.
 */
export async function diffDefinitionVersions(
	kind: DefinitionKind,
	id: string,
	from: string,
	to: string,
): Promise<DefinitionDiff> {
	const [a, b] = await Promise.all([
		getDefinitionVersion(kind, id, from),
		getDefinitionVersion(kind, id, to),
	]);
	const before = versionDefinition(kind, a);
	const after = versionDefinition(kind, b);
	const nodes = (value: Record<string, unknown>) =>
		(Array.isArray(value.nodes) ? (value.nodes as DiffNodeDto[]) : [])
			.map((node) => String(node.id ?? ''))
			.filter(Boolean);
	const edges = (value: Record<string, unknown>) =>
		(Array.isArray(value.edges) ? (value.edges as DiffEdgeDto[]) : []).map((edge) => ({
			source: String(edge.source_node_id ?? ''),
			target: String(edge.target_node_id ?? ''),
		}));
	const topology = diffTopology(
		nodes(before).map((nodeId) => ({
			id: nodeId,
			label: nodeId,
			kind: 'unknown',
		})),
		edges(before).map((edge) => ({
			id: `${edge.source}->${edge.target}`,
			source: edge.source,
			target: edge.target,
		})),
		nodes(after).map((nodeId) => ({
			id: nodeId,
			label: nodeId,
			kind: 'unknown',
		})),
		edges(after).map((edge) => ({
			id: `${edge.source}->${edge.target}`,
			source: edge.source,
			target: edge.target,
		})),
	);
	const changedRecords = (
		beforeValue: Record<string, unknown>,
		afterValue: Record<string, unknown>,
		key: 'nodes' | 'edges',
	): string[] => {
		const byId = (value: Record<string, unknown>) =>
			new Map(
				(Array.isArray(value[key]) ? (value[key] as Array<Record<string, unknown>>) : [])
					.filter((entry) => typeof entry.id === 'string' && entry.id !== '')
					.map((entry) => [String(entry.id), entry] as const),
			);
		const beforeMap = byId(beforeValue);
		const afterMap = byId(afterValue);
		const changed: string[] = [];
		for (const [entryId, entry] of beforeMap) {
			const other = afterMap.get(entryId);
			if (other && JSON.stringify(entry) !== JSON.stringify(other)) changed.push(entryId);
		}
		return changed;
	};
	const changedFields = [
		...changedTopLevelFields(before, after).filter(
			(field) => field !== 'nodes' && field !== 'edges',
		),
		...changedRecords(before, after, 'nodes').map((nodeId) => `node.${nodeId}`),
		...changedRecords(before, after, 'edges').map((edgeId) => `edge.${edgeId}`),
	].sort();
	return {
		addedNodes: topology.addedNodes,
		removedNodes: topology.removedNodes,
		addedEdges: topology.addedEdges,
		removedEdges: topology.removedEdges,
		changedFields,
	};
}

// ── locks ────────────────────────────────────────────────────────

/** The current lease holder; null means unlocked. */
export async function getDefinitionLock(
	kind: DefinitionKind,
	id: string,
): Promise<DefinitionLock | null> {
	let data: LockView | null;
	if (kind === 'workflow') {
		data = await call<LockView | null>(
			client.GET('/api/v1/workflows/{id}/lock', {
				params: { path: { id } },
			}),
		);
	} else if (kind === 'agent') {
		data = await call<LockView | null>(
			client.GET('/api/v1/agents/{id}/lock', {
				params: { path: { id } },
			}),
		);
	} else if (kind === 'node') {
		data = await call<LockView | null>(
			client.GET('/api/v1/templates/node/{id}/lock', {
				params: { path: { id } },
			}),
		);
	} else {
		data = await call<LockView | null>(
			client.GET('/api/v1/templates/trigger/{id}/lock', {
				params: { path: { id } },
			}),
		);
	}
	return toLock(data);
}

/** Claim the lease for an owner; returns the active holder. */
export async function acquireDefinitionLock(
	kind: DefinitionKind,
	id: string,
	owner: { ownerId: string; ownerName: string },
): Promise<DefinitionLock> {
	const body = { owner_id: owner.ownerId, owner_name: owner.ownerName };
	let data: LockView | null;
	if (kind === 'workflow') {
		data = await call<LockView | null>(
			client.POST('/api/v1/workflows/{id}/lock/acquire', {
				params: { path: { id } },
				body,
			}),
		);
	} else if (kind === 'agent') {
		data = await call<LockView | null>(
			client.POST('/api/v1/agents/{id}/lock/acquire', {
				params: { path: { id } },
				body,
			}),
		);
	} else if (kind === 'node') {
		data = await call<LockView | null>(
			client.POST('/api/v1/templates/node/{id}/lock/acquire', {
				params: { path: { id } },
				body,
			}),
		);
	} else {
		data = await call<LockView | null>(
			client.POST('/api/v1/templates/trigger/{id}/lock/acquire', {
				params: { path: { id } },
				body,
			}),
		);
	}
	const lock = toLock(data);
	if (!lock) throw new Error('Lock acquisition returned no holder');
	return lock;
}

/** Renew the lease while editing. */
export async function heartbeatDefinitionLock(
	kind: DefinitionKind,
	id: string,
	leaseId: string,
): Promise<DefinitionLock> {
	const body = { lease_id: leaseId };
	let data: LockView | null;
	if (kind === 'workflow') {
		data = await call<LockView | null>(
			client.POST('/api/v1/workflows/{id}/lock/heartbeat', {
				params: { path: { id } },
				body,
			}),
		);
	} else if (kind === 'agent') {
		data = await call<LockView | null>(
			client.POST('/api/v1/agents/{id}/lock/heartbeat', {
				params: { path: { id } },
				body,
			}),
		);
	} else if (kind === 'node') {
		data = await call<LockView | null>(
			client.POST('/api/v1/templates/node/{id}/lock/heartbeat', {
				params: { path: { id } },
				body,
			}),
		);
	} else {
		data = await call<LockView | null>(
			client.POST('/api/v1/templates/trigger/{id}/lock/heartbeat', {
				params: { path: { id } },
				body,
			}),
		);
	}
	const lock = toLock(data);
	if (!lock) throw new Error('Lock heartbeat returned no holder');
	return lock;
}

/** Release the lease; no-op when held by someone else. */
export async function releaseDefinitionLock(
	kind: DefinitionKind,
	id: string,
	leaseId: string,
	options: { keepalive?: boolean } = {},
): Promise<void> {
	const body = { lease_id: leaseId };
	const requestOptions = options.keepalive ? { body, keepalive: true } : { body };
	if (kind === 'workflow') {
		await call<LockView | null>(
			client.POST('/api/v1/workflows/{id}/lock/release', {
				params: { path: { id } },
				...requestOptions,
			}),
		);
		return;
	}
	if (kind === 'agent') {
		await call<LockView | null>(
			client.POST('/api/v1/agents/{id}/lock/release', {
				params: { path: { id } },
				...requestOptions,
			}),
		);
		return;
	}
	if (kind === 'node') {
		await call<LockView | null>(
			client.POST('/api/v1/templates/node/{id}/lock/release', {
				params: { path: { id } },
				...requestOptions,
			}),
		);
		return;
	}
	await call<LockView | null>(
		client.POST('/api/v1/templates/trigger/{id}/lock/release', {
			params: { path: { id } },
			...requestOptions,
		}),
	);
}

// ── portable config files ───────────────────────────────────────

export type DefinitionConfigEnvelope = ConfigEnvelopeDoc;
export type ImportConfigRequest = ImportConfigRequestDoc;
export type ImportPreview = ImportPreviewDoc;
export type ImportResult = ImportResultDoc;

/** Export one formal definition or draft as a portable config envelope. */
export async function exportDefinitionConfig(
	kind: DefinitionKind,
	id: string,
	source: 'formal' | 'draft' = 'formal',
): Promise<DefinitionConfigEnvelope> {
	return requireData(
		await call<DefinitionConfigEnvelope | null>(
			client.GET('/api/v1/definitions/{kind}/{id}/export', {
				params: { path: { kind, id }, query: { source } },
			}) as never,
		),
		`Config export for ${kind}:${id}`,
	);
}

/** Preview an import without writing, leasing, or emitting events. */
export async function previewDefinitionImport(
	request: ImportConfigRequest,
): Promise<ImportPreview> {
	return requireData(
		await call<ImportPreview | null>(
			client.POST('/api/v1/definitions/import/preview', { body: request }),
		),
		'Import preview',
	);
}

/** Apply an import. Draft mode requires an active editing lease. */
export async function importDefinitionConfig(
	request: ImportConfigRequest,
	guard?: DefinitionWriteGuard | null,
): Promise<ImportResult> {
	return requireData(
		await call<ImportResult | null>(
			client.POST('/api/v1/definitions/import', {
				body: request,
				headers: leaseHeaders(guard),
			}),
		),
		'Import result',
	);
}
