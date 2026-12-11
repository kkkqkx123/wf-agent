import type { AgentLoop, AgentLoopDetail, LoopMessage, LoopVariable } from '#lib/types/models';
import { minutesAgo } from './clock';

type LoopAnalysis = AgentLoopDetail['analysis'];
type LoopIteration = AgentLoopDetail['iterations'][number];
type LoopGraph = AgentLoopDetail['graph'];

export const agentLoops: AgentLoop[] = [
	{
		id: 'loop-3c1f8ab2',
		name: 'Refactor checkpoint restore',
		status: 'running',
		executionType: 'agent',
		iteration: 7,
		maxIterations: 24,
		model: 'gpt-4o-mini',
		tokens: 42_180,
		startedAt: minutesAgo(38),
		updatedAt: minutesAgo(1),
		checkpoints: 3,
		errors: 0,
		starred: true,
		tags: ['refactor', 'checkpoint'],
	},
	{
		id: 'loop-9d47e015',
		name: 'Diagnose flaky integration test',
		status: 'paused',
		executionType: 'agent',
		iteration: 12,
		maxIterations: 30,
		model: 'claude-sonnet',
		tokens: 91_640,
		startedAt: minutesAgo(180),
		updatedAt: minutesAgo(22),
		checkpoints: 5,
		errors: 2,
		starred: false,
		tags: ['debug'],
	},
	{
		id: 'loop-1a83cc40',
		name: 'Draft migration guide',
		status: 'completed',
		executionType: 'agent',
		iteration: 9,
		maxIterations: 16,
		model: 'gpt-4o',
		tokens: 28_400,
		startedAt: minutesAgo(620),
		updatedAt: minutesAgo(560),
		checkpoints: 2,
		errors: 0,
		starred: false,
		tags: ['docs'],
	},
	{
		id: 'loop-72be1f93',
		name: 'Audit tool registry permissions',
		status: 'failed',
		executionType: 'agent',
		iteration: 5,
		maxIterations: 18,
		model: 'claude-sonnet',
		tokens: 37_920,
		startedAt: minutesAgo(900),
		updatedAt: minutesAgo(880),
		checkpoints: 1,
		errors: 4,
		starred: false,
		tags: ['security'],
	},
	{
		id: 'loop-4e09dd51',
		name: 'Summarise weekly incident reports',
		status: 'completed',
		executionType: 'agent',
		iteration: 14,
		maxIterations: 20,
		model: 'gpt-4o-mini',
		tokens: 63_275,
		startedAt: minutesAgo(1500),
		updatedAt: minutesAgo(1420),
		checkpoints: 4,
		errors: 1,
		starred: true,
		tags: ['report', 'incident'],
	},
	{
		id: 'loop-b5c2a778',
		name: 'Prototype hook retry policy',
		status: 'running',
		executionType: 'agent',
		iteration: 3,
		maxIterations: 20,
		model: 'gpt-4o-mini',
		tokens: 12_040,
		startedAt: minutesAgo(4),
		updatedAt: minutesAgo(0),
		checkpoints: 0,
		errors: 0,
		starred: false,
		tags: ['hooks'],
	},
	{
		id: 'loop-6f14b3c9',
		name: 'Investigate storage growth',
		status: 'queued',
		executionType: 'chat',
		shape: 'tree',
		iteration: 0,
		maxIterations: 25,
		model: 'claude-sonnet',
		tokens: 0,
		startedAt: minutesAgo(1),
		updatedAt: minutesAgo(1),
		checkpoints: 0,
		errors: 0,
		starred: false,
		tags: ['storage'],
	},
	{
		id: 'loop-08ca5e27',
		name: 'Clean up deprecated templates',
		status: 'cancelled',
		executionType: 'agent',
		iteration: 6,
		maxIterations: 15,
		model: 'gpt-4o',
		tokens: 19_880,
		startedAt: minutesAgo(2100),
		updatedAt: minutesAgo(2080),
		checkpoints: 2,
		errors: 0,
		starred: false,
		tags: ['cleanup'],
	},
];

export const loopMessages: LoopMessage[] = [
	{
		id: 'msg-01',
		role: 'user',
		content: 'Make checkpoint restore idempotent when the branch already exists.',
		createdAt: minutesAgo(38),
		tokens: 24,
		images: ['data:image/png;base64,iVBORw0KGgo=', 'https://example.com/preview-shot.png'],
	},
	{
		id: 'msg-02',
		role: 'assistant',
		content:
			'I will inspect the restore coordinator first, then check how branch collisions are reported before changing anything.',
		createdAt: minutesAgo(37),
		tokens: 62,
	},
	{
		id: 'msg-03',
		role: 'tool',
		content: 'restore_coordinator.rs:141 — branch_exists returns Err(BranchConflict)',
		createdAt: minutesAgo(35),
		tokens: 18,
		toolName: 'fs.read',
	},
	{
		id: 'msg-04',
		role: 'assistant',
		content:
			'The conflict is raised before the idempotency check runs. Moving the existence probe ahead of the write makes repeated restores converge on the same snapshot.',
		createdAt: minutesAgo(31),
		tokens: 88,
	},
	{
		id: 'msg-05',
		role: 'tool',
		content: 'patched 2 files, 34 insertions, 11 deletions',
		createdAt: minutesAgo(28),
		tokens: 12,
		toolName: 'edit.apply',
	},
	{
		id: 'msg-06',
		role: 'assistant',
		content: 'Running the checkpoint test suite to confirm the restore path is now idempotent.',
		createdAt: minutesAgo(24),
		tokens: 41,
	},
	{
		id: 'msg-07',
		role: 'tool',
		content: '18 passed, 0 failed, 2 skipped',
		createdAt: minutesAgo(19),
		tokens: 9,
		toolName: 'shell.exec',
	},
	{
		id: 'msg-08',
		role: 'assistant',
		content:
			'All restore tests pass. Next I will extend coverage with a repeated-restore case so the guarantee is locked in.',
		createdAt: minutesAgo(3),
		tokens: 54,
	},
];

export const loopVariables: LoopVariable[] = [
	{
		key: 'target_branch',
		type: 'string',
		value: 'refactor/restore',
		scope: 'loop',
		updatedAt: minutesAgo(38),
	},
	{
		key: 'restore_attempts',
		type: 'number',
		value: '3',
		scope: 'loop',
		updatedAt: minutesAgo(19),
	},
	{
		key: 'conflict_policy',
		type: 'string',
		value: 'overwrite',
		scope: 'execution',
		updatedAt: minutesAgo(31),
	},
	{
		key: 'tests_passed',
		type: 'number',
		value: '18',
		scope: 'iteration',
		updatedAt: minutesAgo(19),
	},
	{
		key: 'files_touched',
		type: 'array',
		value: 'restore_coordinator.rs, branch_probe.rs',
		scope: 'loop',
		updatedAt: minutesAgo(28),
	},
	{
		key: 'budget_tokens',
		type: 'number',
		value: '120000',
		scope: 'loop',
		updatedAt: minutesAgo(38),
	},
];

export const loopDetail: AgentLoopDetail = {
	...agentLoops[0],
	summary:
		'Making checkpoint restore idempotent: the branch existence probe now runs before the snapshot write so repeated restores converge instead of raising a conflict.',
	variables: loopVariables,
	messages: loopMessages,
	iterations: [
		{
			index: 1,
			status: 'completed',
			durationMs: 42_000,
			summary: 'Located restore coordinator and branch conflict path',
		},
		{
			index: 2,
			status: 'completed',
			durationMs: 38_000,
			summary: 'Read branch_probe and traced conflict origin',
		},
		{
			index: 3,
			status: 'completed',
			durationMs: 55_000,
			summary: 'Reordered probe ahead of write, applied patch',
		},
		{
			index: 4,
			status: 'completed',
			durationMs: 91_000,
			summary: 'Ran checkpoint suite, 18 passed',
		},
		{
			index: 5,
			status: 'completed',
			durationMs: 47_000,
			summary: 'Reviewed diff for scope creep',
		},
		{
			index: 6,
			status: 'completed',
			durationMs: 33_000,
			summary: 'Created checkpoint before further edits',
		},
		{
			index: 7,
			status: 'running',
			durationMs: 0,
			summary: 'Extending coverage with repeated-restore case',
		},
	],
	graph: {
		nodes: [
			{
				id: 'inspect',
				label: 'Inspect',
				kind: 'tool',
				status: 'completed',
			},
			{
				id: 'read',
				label: 'Read Source',
				kind: 'tool',
				status: 'completed',
			},
			{
				id: 'decide',
				label: 'Decide Fix',
				kind: 'decision',
				status: 'completed',
			},
			{
				id: 'patch',
				label: 'Apply Patch',
				kind: 'tool',
				status: 'completed',
			},
			{
				id: 'verify',
				label: 'Run Tests',
				kind: 'tool',
				status: 'completed',
			},
			{
				id: 'checkpoint',
				label: 'Checkpoint',
				kind: 'snapshot',
				status: 'completed',
			},
			{
				id: 'extend',
				label: 'Extend Coverage',
				kind: 'task',
				status: 'running',
			},
		],
		edges: [
			{ id: 'le1', from: 'inspect', to: 'read' },
			{ id: 'le2', from: 'read', to: 'decide' },
			{ id: 'le3', from: 'decide', to: 'patch' },
			{ id: 'le4', from: 'patch', to: 'verify' },
			{ id: 'le5', from: 'verify', to: 'checkpoint' },
			{ id: 'le6', from: 'checkpoint', to: 'extend' },
			{ id: 'le7', from: 'verify', to: 'decide', label: 'retry' },
		],
	},
	analysis: {
		rootCause: null,
		errorChain: [],
		recoveryHints: ['Resume from checkpoint cp-3 if the suite regresses'],
		toolFrequency: [
			{ tool: 'fs.read', count: 14 },
			{ tool: 'shell.exec', count: 9 },
			{ tool: 'edit.apply', count: 6 },
			{ tool: 'grep.search', count: 4 },
		],
	},
};

function loopOf(id: string): AgentLoop {
	const found = agentLoops.find((entry) => entry.id === id);
	if (!found) throw new Error(`Missing preview loop summary: ${id}`);
	return found;
}

function previewMessages(
	prefix: string,
	entries: Array<[LoopMessage['role'], string, number, string?]>,
): LoopMessage[] {
	return entries.map(([role, content, minutes, toolName], index) => ({
		id: `${prefix}-msg-${index + 1}`,
		role,
		content,
		createdAt: minutesAgo(minutes),
		tokens: Math.max(1, Math.ceil(content.length / 4)),
		...(toolName ? { toolName } : {}),
	}));
}

function previewVariables(
	entries: Array<[string, string, string, string, number]>,
): LoopVariable[] {
	return entries.map(([key, type, value, scope, minutes]) => ({
		key,
		type,
		value,
		scope,
		updatedAt: minutesAgo(minutes),
	}));
}

function previewIterations(entries: Array<[string, number, string?]>): LoopIteration[] {
	return entries.map(([summary, durationMs, status], index) => ({
		index: index + 1,
		status: status ?? 'completed',
		durationMs,
		summary,
	}));
}

function previewGraph(
	nodes: Array<[string, string]>,
	edges: Array<[number, number, string?]>,
	finalStatus = 'completed',
): LoopGraph {
	return {
		nodes: nodes.map(([label, kind], index) => ({
			id: `n${index + 1}`,
			label,
			kind,
			status: index === nodes.length - 1 ? finalStatus : 'completed',
		})),
		edges: edges.map(([from, to, label], index) => ({
			id: `e${index + 1}`,
			from: `n${from + 1}`,
			to: `n${to + 1}`,
			...(label ? { label } : {}),
		})),
	};
}

function detailWith(
	id: string,
	extras: Omit<AgentLoopDetail, keyof AgentLoop | 'analysis'> & {
		analysis?: Partial<LoopAnalysis>;
	},
): AgentLoopDetail {
	return {
		...loopOf(id),
		...extras,
		analysis: {
			rootCause: null,
			errorChain: [],
			recoveryHints: [],
			toolFrequency: [],
			...extras.analysis,
		},
	};
}

const diagnoseFlakyTest: AgentLoopDetail = detailWith('loop-9d47e015', {
	summary:
		'Isolating the checkout integration test flake: the race is in the shared temp-directory cleanup, not in the checkout handler itself.',
	messages: previewMessages('flaky', [
		[
			'user',
			'The checkout integration test fails about one run in five. Find the flaky seam and tell me how to reproduce it.',
			180,
		],
		[
			'assistant',
			'I will rerun the suite, capture the failing stdout and narrow the shared state before proposing a fix.',
			178,
		],
		[
			'tool',
			'tests/common/tempdir.rs:88 — cleanup removes the parent before the child handle closes',
			176,
			'fs.read',
		],
		[
			'assistant',
			'The cleanup race only appears under parallel execution; a single-threaded rerun passes. I paused after reproducing it with the seeded order.',
			170,
		],
		['tool', 'cargo test --test checkout -- --test-threads=1 → 10 passed', 24, 'shell.exec'],
		[
			'assistant',
			'Reproduced under parallel threads. Resume to apply the cleanup guard and rerun the suite.',
			22,
		],
	]),
	iterations: previewIterations([
		['Read the integration suite entrypoint', 12_000],
		['Reran the checkout suite three times', 74_000],
		['Captured failing stdout from the flaky run', 19_000],
		['Traced the shared temp directory lifecycle', 46_000],
		['Compared parallel and single-threaded runs', 88_000],
		['Reproduced the failure with the seeded order', 63_000],
		['Inspected cleanup ordering around child handles', 37_000],
		['Paused after reproduction', 0, 'paused'],
		['Resumed to apply the cleanup guard', 41_000],
		['Reran the full checkout suite', 96_000],
		['Measured the flake rate over ten runs', 110_000],
		['Verified the failure no longer reproduces', 24_000],
	]),
	variables: previewVariables([
		['flake_rate', 'number', '0.2', 'loop', 180],
		['test_seed', 'number', '4242', 'loop', 176],
		['suite', 'string', 'checkout', 'execution', 180],
	]),
	graph: previewGraph(
		[
			['Read Tests', 'tool'],
			['Rerun Suite', 'tool'],
			['Isolate Race', 'decision'],
			['Patch Cleanup', 'tool'],
			['Verify Flake Rate', 'task'],
		],
		[
			[0, 1],
			[1, 2],
			[2, 3],
			[3, 4],
			[1, 2, 'retry'],
		],
	),
	analysis: {
		rootCause:
			'The shared temp-directory cleanup removes the parent before parallel test children close their handles.',
		errorChain: [
			'checkout suite ran in parallel',
			'child handle observed a missing parent directory',
			'checkout assertion failed intermittently',
		],
		recoveryHints: ['Resume from the paused iteration and apply the cleanup guard.'],
		toolFrequency: [
			{ tool: 'shell.exec', count: 8 },
			{ tool: 'fs.read', count: 5 },
			{ tool: 'grep.search', count: 3 },
		],
	},
});

const draftMigrationGuide: AgentLoopDetail = detailWith('loop-1a83cc40', {
	summary:
		'Drafting the checkpoint API migration guide from deprecation notes and current signatures; every sample compiles against the source tree.',
	messages: previewMessages('migration', [
		[
			'user',
			'Draft a migration guide for the old checkpoint API, with before/after snippets.',
			620,
		],
		[
			'assistant',
			'I will collect the deprecated signatures, check the current replacements and write the guide against compiled examples.',
			610,
		],
		[
			'tool',
			'deprecated checkpoint API references: 14 call sites, 6 signatures',
			600,
			'grep.search',
		],
		[
			'assistant',
			'The guide now covers restore, branch creation and rollback; every sample compiles against the current crate.',
			590,
		],
		['tool', 'docs/src/migration/checkpoint.md — 9 sections, 12 snippets', 570, 'fs.write'],
		[
			'assistant',
			'Guide finished; the remaining follow-up is adding it to the documentation sidebar.',
			560,
		],
	]),
	iterations: previewIterations([
		['Read the deprecation notes', 18_000],
		['Collected deprecated signatures', 52_000],
		['Mapped old calls to current replacements', 64_000],
		['Drafted the restore section', 71_000],
		['Drafted branch and rollback sections', 83_000],
		['Compiled every snippet against the crate', 120_000],
		['Fixed two stale imports in samples', 29_000],
		['Reviewed the guide structure', 22_000],
		['Published the guide to the docs tree', 14_000],
	]),
	variables: previewVariables([
		['target_doc', 'string', 'docs/src/migration/checkpoint.md', 'loop', 620],
		['sections', 'number', '9', 'iteration', 570],
		['snippets', 'number', '12', 'iteration', 570],
	]),
	graph: previewGraph(
		[
			['Read Deprecations', 'tool'],
			['Collect Signatures', 'tool'],
			['Map Replacements', 'task'],
			['Write Guide', 'task'],
			['Compile Samples', 'tool'],
			['Publish', 'sink'],
		],
		[
			[0, 1],
			[1, 2],
			[2, 3],
			[3, 4],
			[4, 5],
		],
	),
	analysis: {
		rootCause: null,
		errorChain: [],
		recoveryHints: ['Follow up by linking the new guide from the docs sidebar.'],
		toolFrequency: [
			{ tool: 'grep.search', count: 6 },
			{ tool: 'fs.write', count: 4 },
			{ tool: 'shell.exec', count: 3 },
		],
	},
});

const auditToolPermissions: AgentLoopDetail = detailWith('loop-72be1f93', {
	summary:
		'Auditing tool registry permissions. The run stopped when the shell tool was denied by the sandbox after three retries; the chain points at a missing allow-list entry.',
	messages: previewMessages('permissions', [
		['user', 'Audit the tool registry for permission gaps, starting with shell and fs tools.', 900],
		[
			'assistant',
			'I will enumerate registered tools, compare their declared scopes with the sandbox policy and report mismatches.',
			895,
		],
		['tool', 'configs/tools.toml — shell.exec scope = workspace:write', 890, 'fs.read'],
		['tool', 'sandbox denied: command not in allow-list (exit 126)', 885, 'shell.exec'],
		[
			'assistant',
			'The audit failed after three denied retries: shell.exec declares a wider scope than the sandbox allow-list. Add the command or narrow the scope, then rerun.',
			880,
		],
	]),
	iterations: previewIterations([
		['Enumerated registered tools and declared scopes', 31_000],
		['Compared scopes with the sandbox policy', 44_000],
		['Probed shell.exec against the allow-list', 18_000],
		['Retried the denied command three times', 55_000],
		['Stopped after the third denial', 0, 'failed'],
	]),
	variables: previewVariables([
		['audited_tools', 'number', '12', 'loop', 900],
		['denied_tool', 'string', 'shell.exec', 'loop', 885],
		['retries', 'number', '3', 'iteration', 880],
	]),
	graph: previewGraph(
		[
			['Enumerate Tools', 'tool'],
			['Compare Scopes', 'decision'],
			['Probe Shell', 'tool'],
			['Retry Denied', 'task'],
			['Report Gap', 'sink'],
		],
		[
			[0, 1],
			[1, 2],
			[2, 3],
			[3, 4],
			[1, 4, 'mismatch'],
		],
		'failed',
	),
	analysis: {
		rootCause:
			'shell.exec declares workspace:write but its command is absent from the sandbox allow-list, so every retry is denied.',
		errorChain: [
			'shell.exec requested a command outside the allow-list',
			'the sandbox returned exit code 126',
			'three retries exhausted before the audit could finish',
		],
		recoveryHints: [
			'Add the audited command to the allow-list or narrow shell.exec to workspace:read.',
		],
		toolFrequency: [
			{ tool: 'fs.read', count: 7 },
			{ tool: 'shell.exec', count: 5 },
			{ tool: 'grep.search', count: 2 },
		],
	},
});

const weeklyIncidentDigest: AgentLoopDetail = detailWith('loop-4e09dd51', {
	summary:
		'Summarising the weekly incident reports into one digest with severity, owner and time-to-resolution; the single error was a retried attachment fetch.',
	messages: previewMessages('digest', [
		['user', "Summarise this week's incident reports into one digest.", 1500],
		[
			'assistant',
			'I will list the reports, group them by severity and owner, then compute time-to-resolution for each.',
			1490,
		],
		['tool', 'incidents/2026-11-30..12-06 — 18 reports', 1480, 'fs.list'],
		['tool', 'attachment fetch failed once (503), retry succeeded', 1440, 'http.get'],
		[
			'assistant',
			'Digest assembled: 18 reports, 2 critical, 6 high, median resolution 42 minutes.',
			1430,
		],
		['tool', 'docs/reports/weekly-incident-digest.md', 1420, 'fs.write'],
	]),
	iterations: previewIterations([
		['Loaded the weekly incident index', 20_000],
		['Grouped reports by severity', 26_000],
		['Collected owners from report metadata', 24_000],
		['Computed time-to-resolution', 35_000],
		['Fetched report attachments', 61_000],
		['Retried the failed attachment fetch', 12_000],
		['Aggregated critical incidents', 33_000],
		['Aggregated high-severity incidents', 29_000],
		['Drafted the digest summary', 47_000],
		['Reviewed owner assignments', 22_000],
		['Added median resolution metrics', 18_000],
		['Rendered the Markdown digest', 15_000],
		['Wrote the digest to the reports tree', 11_000],
		['Verified all 18 reports were represented', 16_000],
	]),
	variables: previewVariables([
		['report_count', 'number', '18', 'loop', 1490],
		['critical', 'number', '2', 'iteration', 1430],
		['median_resolution_minutes', 'number', '42', 'iteration', 1430],
	]),
	graph: previewGraph(
		[
			['Load Reports', 'source'],
			['Group Severity', 'task'],
			['Compute Resolution', 'task'],
			['Fetch Attachments', 'tool'],
			['Draft Digest', 'task'],
			['Write Report', 'sink'],
		],
		[
			[0, 1],
			[1, 2],
			[2, 3],
			[3, 4],
			[4, 5],
			[3, 4, 'retry'],
		],
	),
	analysis: {
		rootCause: null,
		errorChain: ['attachment endpoint returned 503', 'retry fetched the attachment successfully'],
		recoveryHints: ['No action needed; the retry succeeded before the digest was written.'],
		toolFrequency: [
			{ tool: 'fs.read', count: 18 },
			{ tool: 'http.get', count: 6 },
			{ tool: 'fs.write', count: 1 },
		],
	},
});

const prototypeRetryPolicy: AgentLoopDetail = detailWith('loop-b5c2a778', {
	summary:
		'Prototyping a hook retry policy with exponential backoff and jitter, measured against the existing transient-failure fixtures.',
	messages: previewMessages('retry-policy', [
		['user', 'Prototype a retry policy for hooks with backoff and jitter.', 4],
		[
			'assistant',
			'I will model the schedule first, then run it against the existing failure fixtures and measure tail latency.',
			3,
		],
		['tool', 'crates/engine/hooks/retry.rs — draft policy', 2, 'fs.write'],
		[
			'assistant',
			'Draft retries three times with a 100 ms base, 2x growth and full jitter; measuring tail latency next.',
			0,
		],
	]),
	iterations: previewIterations([
		['Read hook failure fixtures', 9_000],
		['Drafted the backoff schedule', 21_000],
		['Measuring simulated tail latency', 0, 'running'],
	]),
	variables: previewVariables([
		['base_ms', 'number', '100', 'loop', 3],
		['max_attempts', 'number', '3', 'loop', 3],
		['jitter', 'string', 'full', 'loop', 3],
	]),
	graph: previewGraph(
		[
			['Read Fixtures', 'tool'],
			['Draft Schedule', 'task'],
			['Measure Tail', 'task'],
		],
		[
			[0, 1],
			[1, 2],
		],
		'running',
	),
	analysis: {
		rootCause: null,
		errorChain: [],
		recoveryHints: ['Compare the measured tail latency with the current fixed-delay policy.'],
		toolFrequency: [
			{ tool: 'fs.write', count: 2 },
			{ tool: 'shell.exec', count: 1 },
		],
	},
});

const storageGrowthTree: AgentLoopDetail = detailWith('loop-6f14b3c9', {
	summary:
		'Investigating storage growth across checkpoint partitions. The tree is seeded with the saved branches; the first turn has not started yet.',
	messages: [],
	iterations: [],
	variables: previewVariables([
		['storage_budget_mb', 'number', '512', 'loop', 1],
		['partition', 'string', 'checkpoint-default', 'execution', 1],
	]),
	graph: previewGraph([], []),
	analysis: {
		rootCause: null,
		errorChain: [],
		recoveryHints: ['Open the tree and send the first turn to start the investigation.'],
		toolFrequency: [],
	},
});

const cleanupDeprecatedTemplates: AgentLoopDetail = detailWith('loop-08ca5e27', {
	summary:
		'Cleaning up deprecated template definitions. The run was cancelled after the first batch because the remaining templates still have live references.',
	messages: previewMessages('cleanup', [
		['user', 'Clean up deprecated templates and list anything safe to delete.', 2100],
		[
			'assistant',
			'I will scan references first, then delete only templates with no live callers.',
			2095,
		],
		['tool', 'templates/deprecated references: 11 active, 4 unused', 2090, 'grep.search'],
		[
			'assistant',
			'Deleting the four unused templates. The rest still have references, so I will stop before touching them.',
			2085,
		],
		['tool', 'removed 4 template files', 2082, 'fs.remove'],
		[
			'assistant',
			'Cancelled after the first batch; seven deprecated templates still have live references.',
			2080,
		],
	]),
	iterations: previewIterations([
		['Scanned deprecated template references', 28_000],
		['Classified unused and live templates', 34_000],
		['Deleted the four unused templates', 19_000],
		['Rechecked remaining references', 26_000],
		['Paused before the second batch', 0, 'cancelled'],
		['Reported the seven remaining templates', 8_000],
	]),
	variables: previewVariables([
		['removed', 'number', '4', 'iteration', 2082],
		['remaining', 'number', '7', 'loop', 2080],
		['cancelled', 'string', 'true', 'loop', 2080],
	]),
	graph: previewGraph(
		[
			['Scan References', 'tool'],
			['Classify Templates', 'decision'],
			['Delete Unused', 'tool'],
			['Recheck References', 'task'],
			['Report Remaining', 'sink'],
		],
		[
			[0, 1],
			[1, 2],
			[2, 3],
			[1, 4, 'still referenced'],
			[3, 4],
		],
		'cancelled',
	),
	analysis: {
		rootCause: null,
		errorChain: [],
		recoveryHints: [
			'Remove the remaining references before deleting the other deprecated templates.',
		],
		toolFrequency: [
			{ tool: 'grep.search', count: 9 },
			{ tool: 'fs.remove', count: 4 },
			{ tool: 'fs.read', count: 3 },
		],
	},
});

export const agentLoopDetails: AgentLoopDetail[] = [
	loopDetail,
	diagnoseFlakyTest,
	draftMigrationGuide,
	auditToolPermissions,
	weeklyIncidentDigest,
	prototypeRetryPolicy,
	storageGrowthTree,
	cleanupDeprecatedTemplates,
];

export function findAgentLoopDetail(id: string): AgentLoopDetail | undefined {
	return agentLoopDetails.find((detail) => detail.id === id);
}

/** Register a session the preview created at runtime (tree or linear chat). */
export function registerPreviewAgentLoop(detail: AgentLoopDetail): void {
	if (agentLoops.some((loop) => loop.id === detail.id)) return;
	agentLoops.push(detail);
	agentLoopDetails.push(detail);
}

/** Drop one runtime session from both the list and the detail lookup. */
export function removePreviewAgentLoop(id: string): void {
	const summaryIndex = agentLoops.findIndex((loop) => loop.id === id);
	if (summaryIndex !== -1) agentLoops.splice(summaryIndex, 1);
	const detailIndex = agentLoopDetails.findIndex((detail) => detail.id === id);
	if (detailIndex !== -1) agentLoopDetails.splice(detailIndex, 1);
}

/** Apply a rename to the list row and its detail in one place. */
export function renamePreviewAgentLoop(id: string, title: string): void {
	const summary = agentLoops.find((loop) => loop.id === id);
	if (summary) summary.name = title;
	const detail = agentLoopDetails.find((entry) => entry.id === id);
	if (detail) detail.name = title;
}

/** Create the list row and empty detail a new preview chat session needs. */
export function createPreviewChatSession(input: {
	id: string;
	title: string;
	shape: 'linear' | 'tree';
	profileId?: string | null;
}): AgentLoopDetail {
	const now = minutesAgo(0);
	const detail: AgentLoopDetail = {
		id: input.id,
		name: input.title || input.id,
		status: 'queued',
		executionType: 'chat',
		shape: input.shape,
		iteration: 0,
		maxIterations: 25,
		model: input.profileId ?? '',
		tokens: 0,
		startedAt: now,
		updatedAt: now,
		checkpoints: 0,
		errors: 0,
		starred: false,
		tags: [],
		profileId: input.profileId ?? null,
		summary: input.shape === 'tree' ? 'New tree session.' : 'New linear chat session.',
		variables: [],
		messages: [],
		iterations: [],
		graph: { nodes: [], edges: [] },
		analysis: { rootCause: null, errorChain: [], recoveryHints: [], toolFrequency: [] },
	};
	registerPreviewAgentLoop(detail);
	return detail;
}
