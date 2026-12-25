/** Mock routes: the user-repo git workbench. */

import {
	gitMeta,
	gitFiles,
	gitDiff,
	gitStagedDiff,
	gitCommits,
	gitBranches,
	gitStash,
	gitReflog,
	gitRegistry,
	gitIgnored,
	gitLineCounts,
} from '#lib/fixtures/git';
import type { MockRouter } from '../router';
import { changedCount, changedDiffs, changedFiles } from '../workspace';

/** Mutable preview git state so write actions visibly change the board.
 * The fixtures above are the pristine snapshot; these copies are what the
 * GET handlers serve and what POST /action mutates. */
let liveMeta: Omit<typeof gitMeta, 'upstream'> & { upstream: string | null } = {
	...gitMeta,
	upstream: gitMeta.upstream,
};
let liveFiles = gitFiles.map((file) => ({ ...file }));
const liveStash = gitStash.map((entry) => ({ ...entry }));
const liveBranches = gitBranches.map((branch) => ({ ...branch }));
const liveCommits = gitCommits.map((commit) => ({
	...commit,
	parents: [...commit.parents],
	display_parents: [...commit.display_parents],
}));
let mutationSeq = 0;

function reindexStash(): void {
	liveStash.forEach((entry, index) => {
		entry.index = index;
		entry.name = `stash@{${index}}`;
	});
}

function isConflictedPreview(file: (typeof liveFiles)[number]): boolean {
	return (
		file.staged === 'U' ||
		file.unstaged === 'U' ||
		(file.staged === 'A' && file.unstaged === 'A') ||
		(file.staged === 'D' && file.unstaged === 'D')
	);
}

function togglePreviewFile(path: string): string {
	const file = liveFiles.find((entry) => entry.path === path);
	if (!file) return `preview stage.toggle: ${path} is not on the board`;
	if (isConflictedPreview(file)) return `preview stage.toggle: resolve ${path} first`;
	const stagedNow: string = file.staged;
	if (stagedNow !== '.' && stagedNow !== '?') {
		if (file.staged === 'A') {
			file.staged = '.';
			file.unstaged = '?';
		} else {
			file.unstaged = file.staged;
			file.staged = '.';
		}
		mutationSeq += 1;
		return `preview unstaged ${path}`;
	}
	if (stagedNow === '?') {
		file.staged = 'A';
	} else {
		file.staged = file.unstaged === '.' ? 'M' : file.unstaged;
	}
	file.unstaged = '.';
	mutationSeq += 1;
	return `preview staged ${path}`;
}

function stageAllPreview(): string {
	let count = 0;
	for (const file of liveFiles) {
		if (isConflictedPreview(file) || (file.staged !== '.' && file.staged !== '?')) continue;
		if (file.staged === '?') {
			file.staged = 'A';
		} else if (file.unstaged !== '.') {
			file.staged = file.unstaged;
		} else {
			continue;
		}
		file.unstaged = '.';
		count += 1;
	}
	mutationSeq += 1;
	return `preview staged ${count} file(s)`;
}

function unstageAllPreview(): string {
	let count = 0;
	for (const file of liveFiles) {
		if (file.staged === '.' || file.staged === '?' || isConflictedPreview(file)) continue;
		if (file.staged === 'A') {
			file.staged = '.';
			file.unstaged = '?';
		} else {
			file.unstaged = file.staged;
			file.staged = '.';
		}
		count += 1;
	}
	mutationSeq += 1;
	return `preview unstaged ${count} file(s)`;
}

function discardPreview(path: string): string {
	const at = liveFiles.findIndex((entry) => entry.path === path);
	if (at < 0) return `preview discard: ${path} is not on the board`;
	liveFiles.splice(at, 1);
	mutationSeq += 1;
	return `preview discarded ${path}`;
}

function commitPreview(message: string): string {
	const subject = message.trim() || 'preview commit';
	const id = `preview-commit-${liveCommits.length + 1}`;
	const now = Math.floor(Date.now() / 1000);
	const parents = liveCommits.length > 0 && liveCommits[0] ? [liveCommits[0].id] : [];
	liveCommits.unshift({
		id,
		short_id: id.slice(0, 7),
		author: 'Preview Author',
		email: 'preview@example.com',
		author_timestamp: now,
		committer_name: 'Preview Author',
		committer_email: 'preview@example.com',
		committer_timestamp: now,
		subject,
		body: '',
		parents,
		display_parents: [...parents],
		refs: { head: false, head_branch: null, local_branches: [], remote_branches: [], tags: [] },
	});
	const isStaged = (file: (typeof liveFiles)[number]) =>
		file.staged !== '.' && file.staged !== '?' && !isConflictedPreview(file);
	const committed = liveFiles.filter(isStaged).length;
	liveFiles = liveFiles.filter((file) => !isStaged(file));
	mutationSeq += 1;
	return `preview committed ${committed} file(s): ${subject}`;
}

function stashPushPreview(message: string): string {
	const text = message.trim() || 'WIP on main: preview work';
	liveStash.unshift({
		index: 0,
		id: `preview-stash-${Date.now()}`,
		name: 'stash@{0}',
		branch: 'main',
		timestamp: Math.floor(Date.now() / 1000),
		message: text,
	});
	reindexStash();
	liveFiles = liveFiles.filter((file) => isConflictedPreview(file));
	mutationSeq += 1;
	return `preview stashed: ${text}`;
}

function dropStashPreview(index: number, verb: string): string {
	const at = liveStash.findIndex((entry) => entry.index === index);
	if (at < 0) return `preview ${verb}: no stash@{${index}}`;
	const [removed] = liveStash.splice(at, 1);
	reindexStash();
	mutationSeq += 1;
	return `preview ${verb} ${removed?.name ?? `stash@{${index}}`}`;
}

function checkoutPreview(branch: string): string {
	const hit = liveBranches.find((entry) => entry.name === branch);
	if (!hit) return `preview checkout: no branch ${branch}`;
	for (const entry of liveBranches) entry.current = entry === hit;
	liveMeta = {
		...liveMeta,
		branch: hit.name,
		upstream: hit.upstream,
		ahead: hit.ahead,
		behind: hit.behind,
	};
	mutationSeq += 1;
	return `preview checked out ${branch}`;
}

function applyPreviewAction(action: string, params: Record<string, unknown>): string {
	switch (action) {
		case 'stage.toggle':
			return togglePreviewFile(String(params.path ?? ''));
		case 'stage.all':
			return stageAllPreview();
		case 'unstage.all':
			return unstageAllPreview();
		case 'discard':
			return discardPreview(String(params.path ?? ''));
		case 'discard.unstaged': {
			const target = String(params.path ?? '');
			const file = liveFiles.find((entry) => entry.path === target);
			if (!file) return `preview discard.unstaged: ${target} is not on the board`;
			if (file.staged === '?') return `preview discard.unstaged: ${target} is untracked`;
			if (file.staged !== '.') {
				// Staged content stays; only the unstaged side is dropped.
			} else {
				const at = liveFiles.findIndex((entry) => entry.path === target);
				if (at >= 0) liveFiles.splice(at, 1);
			}
			mutationSeq += 1;
			return `preview discarded unstaged ${target}`;
		}
		case 'commit':
		case 'commit.direct':
			return commitPreview(String(params.message ?? ''));
		case 'stash.push':
			return stashPushPreview(String(params.message ?? ''));
		case 'stash.pop':
			return dropStashPreview(Number(params.index ?? 0), 'popped');
		case 'stash.apply': {
			const index = Number(params.index ?? 0);
			const hit = liveStash.find((entry) => entry.index === index);
			return hit ? `preview applied ${hit.name}` : `preview apply: no stash@{${index}}`;
		}
		case 'stash.drop':
			return dropStashPreview(Number(params.index ?? 0), 'dropped');
		case 'branch.checkout':
			return checkoutPreview(String(params.branch ?? ''));
		case 'branch.create': {
			const name = String(params.branch ?? '').trim() || `preview-branch-${liveBranches.length}`;
			if (!liveBranches.some((entry) => entry.name === name)) {
				liveBranches.push({
					name,
					current: false,
					remote: false,
					upstream: null,
					upstream_gone: false,
					ahead: 0,
					behind: 0,
					commit: liveCommits[0]?.short_id ?? 'previ3w',
					timestamp: 0,
					subject: 'preview branch',
				});
				mutationSeq += 1;
			}
			return `preview created branch ${name}`;
		}
		case 'branch.delete': {
			const name = String(params.branch ?? '');
			const at = liveBranches.findIndex((entry) => entry.name === name);
			if (at < 0) return `preview delete: no branch ${name}`;
			liveBranches.splice(at, 1);
			mutationSeq += 1;
			return `preview deleted branch ${name}`;
		}
		default:
			return `preview ${action}`;
	}
}

export function registerGit(router: MockRouter): void {
	// ---------- user git ----------
	router.on('GET', '/api/v1/git/meta', () => liveMeta);
	router.on('GET', '/api/v1/git/status', () => ({
		branch: liveMeta.branch,
		upstream: liveMeta.upstream,
		ahead: liveMeta.ahead,
		behind: liveMeta.behind,
		staged: liveFiles.filter((file) => file.staged !== '.').length,
		unstaged:
			liveFiles.filter((file) => file.unstaged !== '.' && file.unstaged !== '?').length +
			changedCount(),
		untracked: liveFiles.filter((file) => file.staged === '?').length,
		conflicted: liveFiles.filter((file) => isConflictedPreview(file)).length,
		operation: {
			state: 'none',
			rebase_current: null,
			rebase_total: null,
			message_draft: null,
		},
		unresolved_conflicts: [],
		conflict_scan_skipped: [],
	}));
	router.on('GET', '/api/v1/git/files', () => ({
		files: [...liveFiles, ...changedFiles()],
		nested_roots: [] as string[],
	}));
	router.on('GET', '/api/v1/git/ignored', () => [...gitIgnored]);
	router.on('GET', '/api/v1/git/line-counts', () => gitLineCounts);
	router.on('GET', '/api/v1/git/refs-summary', () => ({
		branches: liveBranches,
		tags: [
			{ name: 'v1-preview', commit: 'previ3w', timestamp: 1700000300, message: 'preview tag' },
		],
		remotes: [{ name: 'origin', url: 'https://preview.example/wf-agent.git', branches: ['main'] }],
		stash: liveStash,
		worktrees: [{ path: '/preview/wf-agent', branch: 'main', commit: 'previ3w', bare: false }],
		recent_branches: ['main', 'preview/demo'],
		recent_authors: [
			{ name: 'Preview Author', email: 'preview@example.com', last_timestamp: 1700000400 },
		],
		my_messages: liveCommits.map((commit) => commit.subject),
		message_template: null,
		errors: {},
	}));
	router.on('GET', '/api/v1/git/discover', () => ({
		current_root: '/preview/wf-agent',
		roots: ['/preview/wf-agent'],
	}));
	router.on('GET', '/api/v1/git/push-preview', () => liveCommits.slice(0, 2));
	router.on('GET', '/api/v1/git/diff', (_p, query) => {
		const path = typeof query.path === 'string' ? query.path.trim() : '';
		const all = [...gitDiff, ...changedDiffs()];
		if (!path) return all;
		const hit = all.filter((row) => row.path === path);
		return hit.length > 0 ? hit : all.slice(0, 1);
	});
	router.on('GET', '/api/v1/git/diff/staged', (_p, query) => {
		const path = typeof query.path === 'string' ? query.path.trim() : '';
		if (!path) return gitStagedDiff;
		return gitStagedDiff.filter((row) => row.path === path);
	});
	router.on('GET', '/api/v1/git/diff/range', (_p, query) => {
		const path = typeof query.path === 'string' ? query.path.trim() : '';
		const all = [...gitDiff, ...changedDiffs()];
		if (!path) return all;
		return all.filter((row) => row.path === path);
	});
	router.on('GET', '/api/v1/git/file', (_p, query) => {
		const path = typeof query.path === 'string' ? query.path : 'preview.txt';
		const rev = typeof query.rev === 'string' && query.rev ? query.rev : 'HEAD';
		const content = [
			`// preview original of ${path} at ${rev}`,
			'export function hello(): string {',
			'\treturn "hello";',
			'}',
			'',
		].join('\n');
		return {
			path,
			rev,
			content,
			content_base64: null,
			size: content.length,
			truncated: false,
			is_binary: false,
			exists: true,
		};
	});
	router.on('GET', '/api/v1/git/commits', () => liveCommits);
	router.on('GET', '/api/v1/git/commits/files', () => [
		{ path: gitFiles[0]?.path ?? 'preview.txt', status: 'M', renamed_from: null },
	]);
	router.on('GET', '/api/v1/git/branches', () => liveBranches);
	router.on('GET', '/api/v1/git/remotes', () => [
		{ name: 'origin', url: 'https://preview.example/wf-agent.git', branches: ['main'] },
	]);
	router.on('GET', '/api/v1/git/tags', () => [
		{ name: 'v1-preview', commit: 'previ3w', timestamp: 1700000300, message: 'preview tag' },
	]);
	router.on('GET', '/api/v1/git/stash', () => liveStash);
	router.on('POST', '/api/v1/git/blame', () => [
		{
			commit: 'previ3w0aaa00000000000000000000000000000000',
			short_commit: 'previ3w',
			author: 'Preview Author',
			author_email: 'preview@example.com',
			timestamp: 1700000000,
			summary: 'Add git workbench skeleton',
			line_no: 1,
			content: 'preview blame line one',
		},
		{
			commit: 'previ3w0bbb00000000000000000000000000000000',
			short_commit: 'previ3w',
			author: 'Preview Author',
			author_email: 'preview@example.com',
			timestamp: 1700000100,
			summary: 'Add git workbench skeleton',
			line_no: 2,
			content: 'preview blame line two',
		},
	]);
	router.on('GET', '/api/v1/git/reflog', () => gitReflog);
	router.on('GET', '/api/v1/git/submodules', () => []);
	router.on('GET', '/api/v1/git/worktrees', () => [
		{ path: '/preview/wf-agent', branch: 'main', commit: 'previ3w', bare: false },
	]);
	router.on('GET', '/api/v1/git/fingerprint', () => ({
		status_hash: `preview-status-${mutationSeq}`,
		head: liveMeta.head,
		branch_summary: 'preview-branches',
	}));
	router.on('GET', '/api/v1/git/registry', () => gitRegistry);
	router.on('POST', '/api/v1/git/commit-message', () => ({
		text: 'chore: update preview changes',
	}));
	router.on('GET', '/api/v1/git/diagnostics', () => ({
		program: '/usr/bin/git',
		version: '2.43.0',
		min_version: '2.24',
		meets_minimum: true,
		program_error: null,
		credential_helpers: [
			{ origin: 'file:/preview/.gitconfig', helper: 'store --file=/preview/.git-credentials' },
		],
		repository: {
			root: '/preview/wf-agent',
			git_common_dir: '/preview/wf-agent/.git',
			fingerprint: 'preview-risk-0001',
			items: [
				{ kind: 'fsmonitor', key: 'core.fsmonitor', value: '/preview/hooks/fsmonitor.sh' },
				{ kind: 'hook', key: 'pre-commit', value: 'preview-hook-hash' },
			],
		},
	}));
	router.on('POST', '/api/v1/git/credentials/clear', (_p, _q, body) => {
		const host = String((body as { host?: unknown } | undefined)?.host ?? '');
		return { host, rejected: true };
	});
	router.on('POST', '/api/v1/git/action', (_p, _q, body) => {
		const action = String((body as { action?: unknown } | undefined)?.action ?? 'unknown');
		const params = ((body as { params?: unknown } | undefined)?.params ?? {}) as Record<
			string,
			unknown
		>;
		const message = applyPreviewAction(action, params);
		return { action, ok: true, message, echo: `git preview ${action}` };
	});
}
