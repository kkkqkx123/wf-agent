/** Mock routes: workflows, their graphs and edit locks. */

import { templates } from '#lib/fixtures/insights';
import { workflows, workflowDetail } from '#lib/fixtures/workflows';
import type { Workflow, WorkflowDetail } from '#lib/types/models';
import { FIXTURE_EPOCH } from '#lib/fixtures/clock';
import { camelToSnakeDeep, pageView, type MockRouter } from '../router';

/** Stable topology text mirroring the backend graph export shape. */
function topologyText(): string {
	const graph = workflowDetail.graph;
	const lines = [`workflow nodes=${graph.nodes.length} edges=${graph.edges.length}`];
	for (const node of graph.nodes) {
		lines.push(`node ${node.id} type=${node.kind}`);
	}
	for (const edge of graph.edges) {
		const condition = edge.label ? ` when \`${edge.label}\`` : '';
		lines.push(`edge ${edge.id} [normal] ${edge.from} -> ${edge.to}${condition}`);
	}
	return lines.join('\n');
}

/** The document the server answers a workflow with: the definition plus
 * the display fields the list view reads from it. */
function workflowDocument(workflow: Workflow | WorkflowDetail): Record<string, unknown> {
	const definition =
		'definition' in workflow
			? workflow.definition
			: {
					...workflowDetail.definition,
					id: workflow.id,
					name: workflow.name,
					description: workflow.description,
				};
	return {
		...definition,
		category: workflow.category,
		tags: workflow.tags,
		author: workflow.author,
		status: workflow.status,
		node_count: workflow.nodeCount,
		edge_count: workflow.edgeCount,
		runs: workflow.runs,
		success_rate: workflow.successRate,
		published: workflow.published,
	};
}

export function registerWorkflows(router: MockRouter): void {
	// ---------- workflows ----------
	router.on('GET', '/api/v1/workflows', (_p, query) => {
		return pageView(camelToSnakeDeep(workflows), +(query.limit ?? 50), +(query.offset ?? 0));
	});
	router.on('GET', '/api/v1/workflows/{id}', (params) => {
		const found =
			workflowDetail.id === params.id
				? workflowDetail
				: (workflows.find((w) => w.id === params.id) ?? workflows[0]);
		const document = workflowDocument(found);
		// Library workflow entries are addressed by template id, not workflow
		// id; keep the template identity while reusing the demo topology.
		const template = templates.find((entry) => entry.id === params.id && entry.kind === 'workflow');
		return camelToSnakeDeep(
			template
				? {
						...document,
						id: template.id,
						name: template.name,
						description: template.description,
					}
				: document,
		);
	});
	router.on('GET', '/api/v1/workflows/{id}/graph', (params) => {
		const detail =
			workflowDetail.id === params.id
				? workflowDetail
				: workflows.find((w) => w.id === params.id)
					? workflowDetail
					: workflowDetail;
		return camelToSnakeDeep(detail.graph);
	});
	router.on('GET', '/api/v1/workflows/{id}/versions', () => [
		{
			label: '1.2.0',
			snapshot_created_at: FIXTURE_EPOCH,
			content_hash: null,
			name: 'Nightly build bump',
			author: 'platform',
			snapshot_kind: 'release',
			reason: 'manual',
			is_current: true,
		},
		{
			label: '1.1.0',
			snapshot_created_at: FIXTURE_EPOCH - 86_400_000,
			content_hash: null,
			name: 'Reorganise test matrix',
			author: 'platform',
			snapshot_kind: 'release',
			reason: 'manual',
			is_current: false,
		},
		{
			label: '1.0.0',
			snapshot_created_at: FIXTURE_EPOCH - 2 * 86_400_000,
			content_hash: null,
			name: 'Tighten sandbox defaults',
			author: 'sre',
			snapshot_kind: 'automatic',
			reason: 'pre-update',
			is_current: false,
		},
	]);
	router.on('GET', '/api/v1/workflows/{id}/graph/nodes', () => {
		return camelToSnakeDeep(
			workflowDetail.graph.nodes.map((node) => ({
				id: node.id,
				name: node.label,
				nodeType: node.kind,
			})),
		);
	});
	router.on('GET', '/api/v1/workflows/{id}/graph/edges', () => {
		return camelToSnakeDeep(
			workflowDetail.graph.edges.map((edge) => ({
				id: edge.id,
				sourceNodeId: edge.from,
				targetNodeId: edge.to,
				edgeType: 'default',
				condition: edge.label ?? null,
			})),
		);
	});
	router.on('GET', '/api/v1/workflows/{id}/graph/summary', () => {
		const nodes = workflowDetail.graph.nodes;
		const edges = workflowDetail.graph.edges;
		const targets = new Set(edges.map((edge) => edge.to));
		const sources = new Set(edges.map((edge) => edge.from));
		const nodeCountsByType: Record<string, number> = {};
		for (const node of nodes) {
			nodeCountsByType[node.kind] = (nodeCountsByType[node.kind] ?? 0) + 1;
		}
		return camelToSnakeDeep({
			workflowId: workflowDetail.id,
			nodeCount: nodes.length,
			edgeCount: edges.length,
			startNodeId: nodes.find((node) => !targets.has(node.id))?.id ?? null,
			endNodeIds: nodes.filter((node) => !sources.has(node.id)).map((node) => node.id),
			nodeCountsByType,
		});
	});
	router.on('GET', '/api/v1/workflows/{id}/graph/neighbors/{nodeId}', () => {
		// Path params never reach the mock (preview calls carry the raw
		// template, not interpolated values), so serve the hub node
		// neighborhood as representative sample data.
		const edges = workflowDetail.graph.edges;
		const nodeId = 'build-bundle';
		return camelToSnakeDeep({
			nodeId,
			predecessors: edges.filter((e) => e.to === nodeId).map((e) => e.from),
			successors: edges.filter((e) => e.from === nodeId).map((e) => e.to),
		});
	});
	router.on('GET', '/api/v1/workflows/{id}/graph/export', (params) => {
		return camelToSnakeDeep({
			workflowId: params.id,
			text: topologyText(),
		});
	});

	// Canonical workflow clone answers the new workflow id directly.
	router.on('POST', '/api/v1/workflows/{id}/clone', (params) => `${params.id}-clone`);
	// Preview has no concurrent editors, so the workflow lock is always free.
	router.on('GET', '/api/v1/workflows/{id}/lock', () => null);
	router.on('POST', '/api/v1/workflows/{id}/lock/acquire', (_p, _q, body) => ({
		owner_id: typeof body?.owner_id === 'string' && body.owner_id ? body.owner_id : 'preview-owner',
		owner_name:
			typeof body?.owner_name === 'string' && body.owner_name ? body.owner_name : 'Preview Owner',
		expires_at: FIXTURE_EPOCH,
		lease_id: 'lease-preview',
	}));
	router.on('POST', '/api/v1/workflows/{id}/lock/heartbeat', (_p, _q, body) => ({
		owner_id: typeof body?.owner_id === 'string' && body.owner_id ? body.owner_id : 'preview-owner',
		owner_name: 'Preview Owner',
		expires_at: FIXTURE_EPOCH,
		lease_id: typeof body?.lease_id === 'string' ? body.lease_id : 'lease-preview',
	}));
	router.on('POST', '/api/v1/workflows/{id}/lock/release', () => null);

	// ---------- workflow CRUD / validation / run ----------
	let workflowSeq = 0;
	const layoutStore = new Map<string, Record<string, unknown>>();

	router.on('POST', '/api/v1/workflows', (_p, _q, body) => {
		const row = (body ?? {}) as Record<string, unknown>;
		const definition = (row.definition ?? row) as Record<string, unknown>;
		const id =
			typeof definition.id === 'string' && definition.id
				? definition.id
				: `wf-preview-${(workflowSeq += 1)}`;
		const name = typeof row.name === 'string' && row.name ? row.name : id;
		const created: Workflow = {
			id,
			name,
			description: typeof definition.description === 'string' ? definition.description : '',
			category: typeof definition.category === 'string' ? definition.category : '',
			tags: Array.isArray(definition.tags) ? (definition.tags as string[]) : [],
			author: typeof definition.author === 'string' ? definition.author : 'preview',
			version: '1.0.0',
			status: 'active',
			nodeCount: Array.isArray(definition.nodes) ? definition.nodes.length : 0,
			edgeCount: Array.isArray(definition.edges) ? definition.edges.length : 0,
			updatedAt: new Date(FIXTURE_EPOCH).toISOString(),
			runs: 0,
			successRate: null,
			published: false,
		};
		workflows.push(created);
		return camelToSnakeDeep(workflowDocument(created));
	});
	router.on('PUT', '/api/v1/workflows/{id}', (params) => params.id);
	router.on('DELETE', '/api/v1/workflows/{id}', (params) => {
		const index = workflows.findIndex((entry) => entry.id === params.id);
		if (index >= 0) workflows.splice(index, 1);
		return true;
	});
	router.on('PATCH', '/api/v1/workflows/{id}/metadata', (params, _q, body) => {
		const target = workflows.find((entry) => entry.id === params.id);
		const updates = (body ?? {}) as Record<string, unknown>;
		if (target) {
			if (typeof updates.name === 'string') target.name = updates.name;
			if (typeof updates.description === 'string') target.description = updates.description;
			if (typeof updates.category === 'string') target.category = updates.category;
			if (Array.isArray(updates.tags)) target.tags = updates.tags as string[];
			if (typeof updates.author === 'string') target.author = updates.author;
			if (typeof updates.status === 'string') target.status = updates.status;
			return camelToSnakeDeep(workflowDocument(target));
		}
		return camelToSnakeDeep(workflowDocument(workflows[0]));
	});
	router.on('POST', '/api/v1/workflows/validate', () => ({}));
	router.on('POST', '/api/v1/workflows/{id}/execute', () => ({
		execution_id: `exec-preview-${(workflowSeq += 1)}`,
	}));
	router.on('GET', '/api/v1/workflows/{id}/versions/{version}', (params) => ({
		version: params.version,
		name: workflowDetail.name,
		created_at: FIXTURE_EPOCH,
		metadata: { author: 'platform' },
		definition: workflowDetail.definition,
	}));

	// ---------- graph analysis ----------
	const ids = () => workflowDetail.graph.nodes.map((node) => node.id);
	router.on('GET', '/api/v1/workflows/{id}/graph/analysis', () => {
		const nodes = workflowDetail.graph.nodes;
		const counts: Record<string, number> = {};
		for (const node of nodes) counts[node.kind] = (counts[node.kind] ?? 0) + 1;
		const nodeIds = ids();
		return {
			cycle_detection: { has_cycle: false, cycle_nodes: [], cycle_edges: [] },
			topological_sort: { success: true, sorted_nodes: nodeIds, cycle_nodes: [] },
			reachability: {
				reachable_from_start: nodeIds,
				reachable_to_end: nodeIds,
				unreachable_nodes: [],
				dead_end_nodes: [],
			},
			node_total: nodes.length,
			edge_total: workflowDetail.graph.edges.length,
			node_counts_by_type: counts,
		};
	});
	router.on('GET', '/api/v1/workflows/{id}/graph/cycles', () => ({
		has_cycle: false,
		cycle_nodes: [],
		cycle_edges: [],
	}));
	router.on('GET', '/api/v1/workflows/{id}/graph/topology', () => ({
		success: true,
		sorted_nodes: ids(),
		cycle_nodes: [],
	}));
	router.on('GET', '/api/v1/workflows/{id}/graph/reachability', () => ({
		reachable_from_start: ids(),
		reachable_to_end: ids(),
		unreachable_nodes: [],
		dead_end_nodes: [],
	}));

	// ---------- canvas layout ----------
	router.on('GET', '/api/v1/workflows/{id}/layout', (params) => layoutStore.get(params.id) ?? null);
	router.on('PUT', '/api/v1/workflows/{id}/layout', (params, _q, body) => {
		const layout = (body ?? {}) as Record<string, unknown>;
		layoutStore.set(params.id, layout);
		return layout;
	});
	router.on('DELETE', '/api/v1/workflows/{id}/layout', (params) => {
		layoutStore.delete(params.id);
		return null;
	});
}
