import { browser } from '$app/env';
import type { ForgeMapping, ForgeProvider } from '#lib/git/links';

export type WorktreeOpenPreference = 'ask' | 'connection' | 'replace';
export type PullPreference = 'default' | 'merge' | 'rebase' | 'ff-only';
export type CommitModePreference = 'select' | 'index';
export type FetchInterval = 5 | 10 | 15 | 30;

export interface GitPreferencesState {
	showLineCounts: boolean;
	commitTreeDefault: boolean;
	showRecentCommits: boolean;
	logAllBranches: boolean;
	defaultMode: CommitModePreference;
	confirmPush: boolean;
	confirmCommitAll: boolean;
	worktreeOpen: WorktreeOpenPreference;
	pullDefault: PullPreference;
	scanDepth: number;
	inlineBlame: boolean;
	blameColumn: boolean;
	aiCommitMessage: boolean;
	autoFetch: boolean;
	autoFetchIntervalMin: FetchInterval;
	forgeMappings: ForgeMapping[];
}

const STORAGE_KEY = 'wf-git-preferences';

const DEFAULTS: GitPreferencesState = {
	showLineCounts: true,
	commitTreeDefault: false,
	showRecentCommits: true,
	logAllBranches: true,
	defaultMode: 'select',
	confirmPush: true,
	confirmCommitAll: true,
	worktreeOpen: 'ask',
	pullDefault: 'default',
	scanDepth: 2,
	inlineBlame: false,
	blameColumn: false,
	aiCommitMessage: false,
	autoFetch: false,
	autoFetchIntervalMin: 5,
	forgeMappings: [],
};

const PROVIDERS: readonly ForgeProvider[] = ['github', 'gitlab', 'bitbucket', 'gitea'];

function sanitizeMappings(raw: unknown): ForgeMapping[] {
	if (!Array.isArray(raw)) return [];
	const out: ForgeMapping[] = [];
	for (const entry of raw) {
		if (!entry || typeof entry !== 'object') continue;
		const row = entry as Record<string, unknown>;
		const domain = typeof row.domain === 'string' ? row.domain.trim().toLowerCase() : '';
		const provider = row.provider as ForgeProvider;
		if (!domain || !PROVIDERS.includes(provider)) continue;
		if (out.some((item) => item.domain === domain)) continue;
		out.push({ domain, provider });
	}
	return out;
}

function read(): Partial<GitPreferencesState> {
	if (!browser) return {};
	try {
		const raw = localStorage.getItem(STORAGE_KEY);
		if (!raw) return {};
		const parsed = JSON.parse(raw) as Record<string, unknown>;
		return {
			showLineCounts:
				typeof parsed.showLineCounts === 'boolean' ? parsed.showLineCounts : undefined,
			commitTreeDefault:
				typeof parsed.commitTreeDefault === 'boolean' ? parsed.commitTreeDefault : undefined,
			showRecentCommits:
				typeof parsed.showRecentCommits === 'boolean' ? parsed.showRecentCommits : undefined,
			logAllBranches:
				typeof parsed.logAllBranches === 'boolean' ? parsed.logAllBranches : undefined,
			defaultMode:
				parsed.defaultMode === 'index' || parsed.defaultMode === 'select'
					? parsed.defaultMode
					: undefined,
			confirmPush: typeof parsed.confirmPush === 'boolean' ? parsed.confirmPush : undefined,
			confirmCommitAll:
				typeof parsed.confirmCommitAll === 'boolean' ? parsed.confirmCommitAll : undefined,
			worktreeOpen:
				parsed.worktreeOpen === 'ask' ||
				parsed.worktreeOpen === 'connection' ||
				parsed.worktreeOpen === 'replace'
					? parsed.worktreeOpen
					: undefined,
			pullDefault:
				parsed.pullDefault === 'default' ||
				parsed.pullDefault === 'merge' ||
				parsed.pullDefault === 'rebase' ||
				parsed.pullDefault === 'ff-only'
					? parsed.pullDefault
					: undefined,
			scanDepth:
				typeof parsed.scanDepth === 'number' && Number.isFinite(parsed.scanDepth)
					? Math.min(5, Math.max(0, Math.round(parsed.scanDepth)))
					: undefined,
			inlineBlame: typeof parsed.inlineBlame === 'boolean' ? parsed.inlineBlame : undefined,
			blameColumn: typeof parsed.blameColumn === 'boolean' ? parsed.blameColumn : undefined,
			aiCommitMessage:
				typeof parsed.aiCommitMessage === 'boolean' ? parsed.aiCommitMessage : undefined,
			autoFetch: typeof parsed.autoFetch === 'boolean' ? parsed.autoFetch : undefined,
			autoFetchIntervalMin:
				parsed.autoFetchIntervalMin === 5 ||
				parsed.autoFetchIntervalMin === 10 ||
				parsed.autoFetchIntervalMin === 15 ||
				parsed.autoFetchIntervalMin === 30
					? parsed.autoFetchIntervalMin
					: undefined,
			forgeMappings: Array.isArray(parsed.forgeMappings)
				? sanitizeMappings(parsed.forgeMappings)
				: undefined,
		};
	} catch {
		return {};
	}
}

class GitPreferencesStore {
	showLineCounts = $state(DEFAULTS.showLineCounts);
	commitTreeDefault = $state(DEFAULTS.commitTreeDefault);
	showRecentCommits = $state(DEFAULTS.showRecentCommits);
	logAllBranches = $state(DEFAULTS.logAllBranches);
	defaultMode = $state<CommitModePreference>(DEFAULTS.defaultMode);
	confirmPush = $state(DEFAULTS.confirmPush);
	confirmCommitAll = $state(DEFAULTS.confirmCommitAll);
	worktreeOpen = $state<WorktreeOpenPreference>(DEFAULTS.worktreeOpen);
	pullDefault = $state<PullPreference>(DEFAULTS.pullDefault);
	scanDepth = $state(DEFAULTS.scanDepth);
	inlineBlame = $state(DEFAULTS.inlineBlame);
	blameColumn = $state(DEFAULTS.blameColumn);
	aiCommitMessage = $state(DEFAULTS.aiCommitMessage);
	autoFetch = $state(DEFAULTS.autoFetch);
	autoFetchIntervalMin = $state<FetchInterval>(DEFAULTS.autoFetchIntervalMin);
	forgeMappings = $state<ForgeMapping[]>([]);

	constructor() {
		const stored = read();
		if (stored.showLineCounts !== undefined) this.showLineCounts = stored.showLineCounts;
		if (stored.commitTreeDefault !== undefined) this.commitTreeDefault = stored.commitTreeDefault;
		if (stored.showRecentCommits !== undefined) this.showRecentCommits = stored.showRecentCommits;
		if (stored.logAllBranches !== undefined) this.logAllBranches = stored.logAllBranches;
		if (stored.defaultMode !== undefined) this.defaultMode = stored.defaultMode;
		if (stored.confirmPush !== undefined) this.confirmPush = stored.confirmPush;
		if (stored.confirmCommitAll !== undefined) this.confirmCommitAll = stored.confirmCommitAll;
		if (stored.worktreeOpen !== undefined) this.worktreeOpen = stored.worktreeOpen;
		if (stored.pullDefault !== undefined) this.pullDefault = stored.pullDefault;
		if (stored.scanDepth !== undefined) this.scanDepth = stored.scanDepth;
		if (stored.inlineBlame !== undefined) this.inlineBlame = stored.inlineBlame;
		if (stored.blameColumn !== undefined) this.blameColumn = stored.blameColumn;
		if (stored.aiCommitMessage !== undefined) this.aiCommitMessage = stored.aiCommitMessage;
		if (stored.autoFetch !== undefined) this.autoFetch = stored.autoFetch;
		if (stored.autoFetchIntervalMin !== undefined) {
			this.autoFetchIntervalMin = stored.autoFetchIntervalMin;
		}
		if (stored.forgeMappings !== undefined) this.forgeMappings = stored.forgeMappings;
	}

	persist(): void {
		if (!browser) return;
		try {
			const snapshot: GitPreferencesState = {
				showLineCounts: this.showLineCounts,
				commitTreeDefault: this.commitTreeDefault,
				showRecentCommits: this.showRecentCommits,
				logAllBranches: this.logAllBranches,
				defaultMode: this.defaultMode,
				confirmPush: this.confirmPush,
				confirmCommitAll: this.confirmCommitAll,
				worktreeOpen: this.worktreeOpen,
				pullDefault: this.pullDefault,
				scanDepth: this.scanDepth,
				inlineBlame: this.inlineBlame,
				blameColumn: this.blameColumn,
				aiCommitMessage: this.aiCommitMessage,
				autoFetch: this.autoFetch,
				autoFetchIntervalMin: this.autoFetchIntervalMin,
				forgeMappings: this.forgeMappings,
			};
			localStorage.setItem(STORAGE_KEY, JSON.stringify(snapshot));
		} catch {
			// Storage may be unavailable in private or embedded contexts.
		}
	}

	setForgeMapping(domain: string, provider: ForgeProvider): void {
		const clean = domain.trim().toLowerCase();
		if (!clean || !PROVIDERS.includes(provider)) return;
		const rest = this.forgeMappings.filter((item) => item.domain !== clean);
		this.forgeMappings = [...rest, { domain: clean, provider }];
		this.persist();
	}

	removeForgeMapping(domain: string): void {
		this.forgeMappings = this.forgeMappings.filter((item) => item.domain !== domain);
		this.persist();
	}
}

export const gitPrefs = new GitPreferencesStore();
