/** Reverse dependency queries for shared definitions and resources.
 *
 * Definition kinds map to the server's dependency kinds: a workflow or an
 * agent definition is referenced as a sub-workflow, while node and trigger
 * templates keep their own reference kinds. The kind is never guessed.
 */
import { client } from '#lib/api/client';
import { call } from '#lib/api/envelope';
import { t } from '#lib/i18n';
import { toasts } from '#lib/stores/toast.svelte';
import type { DefinitionKind, DependentImpact, PromoteReport } from '#lib/types/models';

/** One reference location inside a dependent workflow or agent template. */
export interface DependentEntry {
	dependentKind: string;
	workflowId: string;
	workflowName: string;
	nodeId: string;
	field: string;
}

export function dependencyKindFor(kind: DefinitionKind): string {
	switch (kind) {
		case 'workflow':
		case 'agent':
			return 'sub_workflow';
		case 'node':
			return 'node';
		case 'trigger':
			return 'trigger';
	}
}

function toDependentEntry(value: unknown): DependentEntry {
	const row = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
	return {
		dependentKind: String(row.dependent_kind ?? ''),
		workflowId: String(row.workflow_id ?? ''),
		workflowName: String(row.workflow_name ?? ''),
		nodeId: String(row.node_id ?? ''),
		field: String(row.field ?? ''),
	};
}

function toDependentImpact(value: unknown): DependentImpact {
	const row = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
	return {
		dependentKind: String(row.dependent_kind ?? ''),
		workflowId: String(row.workflow_id ?? ''),
		workflowName: String(row.workflow_name ?? ''),
		nodeId: String(row.node_id ?? ''),
		field: String(row.field ?? ''),
		level: String(row.level ?? ''),
		errors: Array.isArray(row.errors) ? row.errors.map(String) : [],
		warnings: Array.isArray(row.warnings) ? row.warnings.map(String) : [],
	};
}

/** Parse the shared impact report shape returned by write and audit endpoints. */
export function toPromoteReport(value: unknown): PromoteReport {
	const row = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
	return {
		resourceKind: String(row.resource_kind ?? ''),
		resourceId: String(row.resource_id ?? ''),
		dependents: Array.isArray(row.dependents) ? row.dependents.map(toDependentImpact) : [],
		errorCount: Number(row.error_count ?? 0),
		warningCount: Number(row.warning_count ?? 0),
		passCount: Number(row.pass_count ?? 0),
	};
}

/** Show the shared downstream impact summary after a definition write. */
export function showImpactToast(report: PromoteReport): void {
	if (report.dependents.length === 0) return;
	const message = t('domain.definition.impactSummary', {
		count: report.dependents.length,
		passed: report.passCount,
		warnings: report.warningCount,
		errors: report.errorCount,
	});
	if (report.errorCount > 0) toasts.warning(message);
	else toasts.success(message);
}

/** List every workflow location referencing a shared resource. */
export async function getDependents(kind: DefinitionKind, id: string): Promise<DependentEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/dependencies/dependents', {
			params: { query: { kind: dependencyKindFor(kind), id } },
		}),
	);
	return Array.isArray(data) ? data.map(toDependentEntry) : [];
}

/** Revalidate every dependent of a shared resource without mutating state. */
export async function getDependencyImpact(
	kind: DefinitionKind,
	id: string,
): Promise<PromoteReport> {
	const data = await call<unknown>(
		client.GET('/api/v1/dependencies/impact', {
			params: { query: { kind: dependencyKindFor(kind), id } },
		}),
	);
	return toPromoteReport(data);
}
