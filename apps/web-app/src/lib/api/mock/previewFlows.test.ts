/**
 * Preview flow smoke tests: the three surfaces that were completely broken
 * when their endpoints were missing — execution analysis, template editing
 * and system settings — plus the resource dialogs and global search.
 */

import { describe, expect, it, vi } from 'vitest';

// The services import `#lib/api/client`, which only resolves to the fixture
// client when Vite runs in preview mode. Bind it here so these flow tests
// exercise the same mock router the preview build uses.
vi.mock('#lib/api/client', async () => await import('../client.preview'));

import { agentLoops, findAgentLoopDetail } from '#lib/fixtures/agentLoops';
import { executionGraphs, executions } from '#lib/fixtures/executions';
import {
	acquireDefinitionLock,
	listDefinitionDrafts,
	listDefinitionVersions,
	promoteDefinitionDraft,
	releaseDefinitionLock,
} from '#lib/services/definitions';
import {
	getExecutionEfficiency,
	getExecutionGraphNeighbors,
	getExecutionSlowNodes,
} from '#lib/services/graph';
import { getExecutionNodeTraces as nodeTracePage } from '#lib/services/node-trace';
import {
	getExecutionLifecycle,
	loadRetentionSettings,
	scanRetention,
} from '#lib/services/retention';
import { listAuthProviders } from '#lib/services/auth';
import { getSkillContent, getToolDetail, executeTool } from '#lib/services/resources';
import { getBackendDeployJob, listBackends, planBackendDeploy } from '#lib/services/backends';
import {
	listLoopCheckpoints,
	exportToWorkspace,
	getExternalUpdateHint,
	getReconcilePoint,
	getSyncConfig,
	importFromExternal,
	rebaseBaseline,
} from '#lib/services/checkpoints';
import { deleteAllEvents } from '#lib/services/events';
import { getUnifiedExecutionDetail, listUnifiedExecutions } from '#lib/services/executions';
import {
	getAgentLoop,
	getLoopGraph,
	listLoopIterations,
	listLoopMessages,
	listLoopTimeline,
	listLoopVariables,
} from '#lib/services/agent-loops';
import { mentionSearch } from '#lib/services/mentions';
import { unifiedSearch } from '#lib/services/search';
import {
	createWorkflow,
	deleteWorkflow,
	replaceWorkflow,
	updateWorkflow,
} from '#lib/services/workflows';

const execution = executions[0];
const workflowGraph = executionGraphs[execution.workflowId];
const firstNode = workflowGraph.graph.nodes[0].id;

describe('preview execution detail flows', () => {
	it('serves graph neighbors, traces and analysis aggregates', async () => {
		const [slow, efficiency, neighbors, traces] = await Promise.all([
			getExecutionSlowNodes(execution.id),
			getExecutionEfficiency(execution.id),
			getExecutionGraphNeighbors(execution.id, firstNode),
			nodeTracePage(execution.id),
		]);
		expect(slow.length).toBeGreaterThan(0);
		expect(efficiency?.optimalSteps).toBeGreaterThan(0);
		expect(neighbors).toHaveProperty('successors');
		expect(traces.items.length).toBeGreaterThan(0);
	});

	it('serves lifecycle state', async () => {
		const lifecycle = await getExecutionLifecycle(execution.id);
		expect(lifecycle?.state).toBeTruthy();
	});
});

describe('preview template definition flows', () => {
	it('lists drafts and versions and toggles the edit lock', async () => {
		const drafts = await listDefinitionDrafts('node', 'tpl-node-http');
		expect(drafts.length).toBeGreaterThan(0);

		const versions = await listDefinitionVersions('node', 'tpl-node-http');
		expect(versions.length).toBeGreaterThan(0);

		const lock = await acquireDefinitionLock('node', 'tpl-node-http', {
			ownerId: 'owner-1',
			ownerName: 'Preview User',
		});
		expect(lock.ownerId).toBe('owner-1');
		expect(lock.leaseId).toBeTruthy();
		await releaseDefinitionLock('node', 'tpl-node-http', lock.leaseId ?? 'lease-preview');

		const promoted = await promoteDefinitionDraft('node', drafts[0].id, {
			leaseId: 'lease-preview',
			revision: 0,
		});
		expect(typeof promoted.errorCount).toBe('number');
	});
});

describe('preview settings and resource flows', () => {
	it('serves retention settings and scan reports', async () => {
		const settings = await loadRetentionSettings();
		expect(settings).toHaveProperty('checkpoints');
		const report = await scanRetention(true);
		expect(report).toHaveProperty('scanned');
	});

	it('serves remote backends and deployment plans', async () => {
		const backends = await listBackends();
		expect(backends?.length).toBeGreaterThan(0);
		const plan = await planBackendDeploy('staging', { action: 'install' });
		expect(plan).toHaveProperty('steps');
		const job = await getBackendDeployJob('staging', 'job-preview-1');
		expect(job.status).toBe('succeeded');
	});

	it('serves tool detail, execution, auth providers and skill content', async () => {
		const tool = await getToolDetail('tool-shell');
		expect(tool.parameters?.properties.command).toBeTruthy();
		const run = await executeTool('tool-shell', { command: 'echo hi' });
		expect(run.success).toBe(true);
		const providers = await listAuthProviders();
		expect(providers.length).toBeGreaterThan(0);
		const content = await getSkillContent('code-review');
		expect(content).toContain('code-review');
	});
});

describe('preview search flows', () => {
	it('returns unified search hits and mention candidates', async () => {
		const search = await unifiedSearch({ q: 'release' });
		expect(search.total).toBeGreaterThan(0);
		const mentions = await mentionSearch({ q: 'release' });
		expect(mentions.items.length).toBeGreaterThan(0);
	});
});

describe('preview workflow and workspace sync flows', () => {
	it('creates, updates, replaces and deletes a workflow', async () => {
		const created = await createWorkflow('Preview Flow', { nodes: [], edges: [] });
		expect(created.id).toContain('wf-preview');

		const updated = await updateWorkflow(created.id, { name: 'Renamed Flow' });
		expect(updated.id).toBe(created.id);

		const guard = { leaseId: 'lease-preview', revision: 0 };
		const replaced = await replaceWorkflow(
			created.id,
			{
				id: created.id,
				name: 'Renamed Flow',
				nodes: [],
				edges: [],
			},
			guard,
		);
		expect(replaced.id).toBe(created.id);
		expect(await deleteWorkflow(created.id, guard)).toBe(true);
	});

	it('round-trips the external workspace sync', async () => {
		const config = await getSyncConfig();
		expect(config?.autoCommit).toBe(true);
		const hint = await getExternalUpdateHint();
		expect(hint?.fileCount).toBe(2);
		const point = await getReconcilePoint();
		expect(point?.internalMain).toBeTruthy();

		const exported = await exportToWorkspace(true);
		expect(exported.idempotent).toBe(false);
		const imported = await importFromExternal();
		expect(imported.fileCount).toBe(2);
		const rebased = await rebaseBaseline({ mode: 'branch', branch: 'main' });
		expect(rebased.newAnchor).toBeTruthy();
	});

	it('clears the event store', async () => {
		await deleteAllEvents();
	});
});

describe('preview session list flows', () => {
	it('resolves every listed session to its own detail data', async () => {
		for (const loop of agentLoops) {
			const detail = await getAgentLoop(loop.id);
			const fixture = findAgentLoopDetail(loop.id);
			expect(fixture).toBeDefined();
			expect(detail.id).toBe(loop.id);
			expect(detail.name).toBe(loop.name);
			expect((await listLoopMessages(loop.id)).items.length).toBe(fixture?.messages.length);
			expect((await listLoopVariables(loop.id)).length).toBe(fixture?.variables.length);
			expect((await listLoopIterations(loop.id)).items.length).toBe(loop.iteration);
			expect((await getLoopGraph(loop.id)).nodes.length).toBe(fixture?.graph.nodes.length);
			await listLoopTimeline(loop.id);
			await listLoopCheckpoints(loop.id);
		}
	});

	it('carries the chat shape into the unified execution list and detail', async () => {
		const page = await listUnifiedExecutions({ limit: 100 });
		const treeRow = page.items.find((item) => item.id === 'loop-6f14b3c9');
		expect(treeRow?.kind).toBe('chat');
		expect(treeRow?.shape).toBe('tree');

		const detail = await getUnifiedExecutionDetail('loop-6f14b3c9');
		expect(detail.executionType).toBe('chat');
		expect(detail.shape).toBe('tree');
	});
});
