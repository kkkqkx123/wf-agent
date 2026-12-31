import { SHORTCUT_ACTIONS } from '#lib/shortcuts/actions';
import { validateCustomTheme } from '#lib/theme/custom-theme';
import type { CustomTheme } from '#lib/stores/preferences.svelte';
import { t } from '#lib/i18n';

/**
 * Portable settings backup: local appearance track, shortcut overrides and
 * server behavior document in one versioned file. Version stays at one;
 * unknown versions, unknown keys and type errors are rejected, never
 * repaired. Session drafts, lock identity and secrets never enter a backup.
 * Fields added after the first release stay optional so older backup files
 * keep importing; missing fields fall back to store defaults.
 */

export const BACKUP_VERSION = 1;

export type BackupTheme = 'light' | 'dark' | 'system';
export type BackupThemePreset = 'default' | 'paper' | 'slate' | 'warm' | 'custom';
export type BackupAccent = 'orange' | 'blue' | 'violet' | 'green';
export type BackupDensity = 'compact' | 'default' | 'comfortable';
export type BackupFontSize = 'small' | 'default' | 'large';
export type BackupMinimap = 'auto' | 'on' | 'off';
export type BackupExecutionFloatSize = 'compact' | 'standard';
export type BackupToolDetail = 'compact' | 'balanced' | 'verbose';
export type BackupAutoTitleMode = 'off' | 'truncate' | 'llm';
export type BackupChatExecution = 'agent' | 'workflow' | 'chat' | 'tree';
export interface LocalPreferencesBackup {
	theme: BackupTheme;
	themePreset?: BackupThemePreset;
	accent?: BackupAccent;
	customTheme?: CustomTheme | null;
	density: BackupDensity;
	fontSize?: BackupFontSize;
	sidebarCollapsed: boolean;
	sidebarWidth: number;
	inspectorWidth: number;
	inspectorPinned: boolean;
	minimapMode: BackupMinimap;
	executionFloatExpanded?: boolean;
	executionFloatHidden?: boolean;
	executionFloatLegend?: boolean;
	executionFloatSize?: BackupExecutionFloatSize;
	editorFontSize?: number;
	editorWordWrap?: boolean;
	editorFormatOnSave?: boolean;
	editorCodeActionsOnSave?: boolean;
	toolOutputPreviews: boolean;
	toolOutputDetail: BackupToolDetail;
	reasoningVisible: boolean;
	recapEnabled?: boolean;
	autoTitleMode?: BackupAutoTitleMode;
	titleModel?: string;
	chatExecutionType: BackupChatExecution;
}

export interface BehaviorBackup {
	pageSize: number;
	streamFollow: boolean;
	reduceMotion: boolean;
}

export type ShortcutBackup = Record<string, string | null>;

export interface SettingsBackup {
	version: number;
	preferences: LocalPreferencesBackup;
	shortcuts: ShortcutBackup;
	behavior: BehaviorBackup;
}

const KNOWN_ACTION_IDS = new Set(SHORTCUT_ACTIONS.map((action) => action.id));

const PREFERENCE_KEYS: ReadonlyArray<keyof LocalPreferencesBackup> = [
	'theme',
	'themePreset',
	'accent',
	'customTheme',
	'density',
	'fontSize',
	'sidebarCollapsed',
	'sidebarWidth',
	'inspectorWidth',
	'inspectorPinned',
	'minimapMode',
	'executionFloatExpanded',
	'executionFloatHidden',
	'executionFloatLegend',
	'executionFloatSize',
	'editorFontSize',
	'editorWordWrap',
	'editorFormatOnSave',
	'editorCodeActionsOnSave',
	'toolOutputPreviews',
	'toolOutputDetail',
	'reasoningVisible',
	'recapEnabled',
	'autoTitleMode',
	'titleModel',
	'chatExecutionType',
];

const BEHAVIOR_KEYS: ReadonlyArray<keyof BehaviorBackup> = [
	'pageSize',
	'streamFollow',
	'reduceMotion',
];

const PAGE_SIZE_OPTIONS = [25, 50, 100];

function isObject(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function reject(message: string): never {
	throw new Error(message);
}

function checkNoUnknownKeys(
	value: Record<string, unknown>,
	known: ReadonlyArray<string>,
	section: string,
): void {
	for (const key of Object.keys(value)) {
		if (!known.includes(key)) reject(`Unknown ${section} key: ${key}`);
	}
}

function checkBoolean(value: unknown, field: string): boolean {
	if (typeof value !== 'boolean') reject(`Invalid ${field}: expected boolean`);
	return value as boolean;
}

function validatePreferences(raw: unknown): LocalPreferencesBackup {
	if (!isObject(raw)) reject('Invalid preferences: expected object');
	checkNoUnknownKeys(raw, PREFERENCE_KEYS, 'preferences');
	const { theme, density, minimapMode, toolOutputDetail } = raw;
	if (theme !== 'light' && theme !== 'dark' && theme !== 'system') {
		reject('Invalid preferences.theme');
	}
	if (density !== 'compact' && density !== 'default' && density !== 'comfortable') {
		reject('Invalid preferences.density');
	}
	const fontSize = raw.fontSize ?? 'default';
	if (fontSize !== 'small' && fontSize !== 'default' && fontSize !== 'large') {
		reject('Invalid preferences.fontSize');
	}
	if (minimapMode !== 'auto' && minimapMode !== 'on' && minimapMode !== 'off') {
		reject('Invalid preferences.minimapMode');
	}
	if (
		toolOutputDetail !== 'compact' &&
		toolOutputDetail !== 'balanced' &&
		toolOutputDetail !== 'verbose'
	) {
		reject('Invalid preferences.toolOutputDetail');
	}
	const themePreset = raw.themePreset ?? 'default';
	if (
		themePreset !== 'default' &&
		themePreset !== 'paper' &&
		themePreset !== 'slate' &&
		themePreset !== 'warm' &&
		themePreset !== 'custom'
	) {
		reject('Invalid preferences.themePreset');
	}
	const accent = raw.accent ?? 'orange';
	if (accent !== 'orange' && accent !== 'blue' && accent !== 'violet' && accent !== 'green') {
		reject('Invalid preferences.accent');
	}
	const customTheme = raw.customTheme ?? null;
	if (customTheme !== null && !validateCustomTheme(customTheme)) {
		reject('Invalid preferences.customTheme');
	}
	const executionFloatSize = raw.executionFloatSize ?? 'standard';
	if (executionFloatSize !== 'compact' && executionFloatSize !== 'standard') {
		reject('Invalid preferences.executionFloatSize');
	}
	const sidebarWidth = raw.sidebarWidth;
	const inspectorWidth = raw.inspectorWidth;
	const chatExecutionType = raw.chatExecutionType ?? 'agent';
	if (
		chatExecutionType !== 'agent' &&
		chatExecutionType !== 'workflow' &&
		chatExecutionType !== 'chat' &&
		chatExecutionType !== 'tree'
	) {
		reject('Invalid preferences.chatExecutionType');
	}
	if (
		typeof sidebarWidth !== 'number' ||
		!Number.isFinite(sidebarWidth) ||
		sidebarWidth < 120 ||
		sidebarWidth > 360
	) {
		reject('Invalid preferences.sidebarWidth');
	}
	if (
		typeof inspectorWidth !== 'number' ||
		!Number.isFinite(inspectorWidth) ||
		inspectorWidth < 240 ||
		inspectorWidth > 720
	) {
		reject('Invalid preferences.inspectorWidth');
	}
	const editorFontSize = raw.editorFontSize ?? 13;
	if (
		typeof editorFontSize !== 'number' ||
		!Number.isFinite(editorFontSize) ||
		editorFontSize < 10 ||
		editorFontSize > 24
	) {
		reject('Invalid preferences.editorFontSize');
	}
	const autoTitleMode = raw.autoTitleMode ?? 'truncate';
	if (autoTitleMode !== 'off' && autoTitleMode !== 'truncate' && autoTitleMode !== 'llm') {
		reject('Invalid preferences.autoTitleMode');
	}
	const titleModel = raw.titleModel ?? '';
	if (typeof titleModel !== 'string') {
		reject('Invalid preferences.titleModel');
	}
	return {
		theme: theme as BackupTheme,
		themePreset: themePreset as BackupThemePreset,
		accent: accent as BackupAccent,
		customTheme: customTheme as CustomTheme | null,
		density: density as BackupDensity,
		fontSize: fontSize as BackupFontSize,
		sidebarCollapsed: checkBoolean(raw.sidebarCollapsed, 'preferences.sidebarCollapsed'),
		sidebarWidth: sidebarWidth as number,
		inspectorWidth: inspectorWidth as number,
		inspectorPinned: checkBoolean(raw.inspectorPinned, 'preferences.inspectorPinned'),
		minimapMode: minimapMode as BackupMinimap,
		executionFloatExpanded: checkBoolean(
			raw.executionFloatExpanded ?? false,
			'preferences.executionFloatExpanded',
		),
		executionFloatHidden: checkBoolean(
			raw.executionFloatHidden ?? false,
			'preferences.executionFloatHidden',
		),
		executionFloatLegend: checkBoolean(
			raw.executionFloatLegend ?? false,
			'preferences.executionFloatLegend',
		),
		executionFloatSize: executionFloatSize as BackupExecutionFloatSize,
		editorFontSize: editorFontSize as number,
		editorWordWrap: checkBoolean(raw.editorWordWrap ?? false, 'preferences.editorWordWrap'),
		editorFormatOnSave: checkBoolean(
			raw.editorFormatOnSave ?? false,
			'preferences.editorFormatOnSave',
		),
		editorCodeActionsOnSave: checkBoolean(
			raw.editorCodeActionsOnSave ?? false,
			'preferences.editorCodeActionsOnSave',
		),
		toolOutputPreviews: checkBoolean(raw.toolOutputPreviews, 'preferences.toolOutputPreviews'),
		toolOutputDetail: toolOutputDetail as BackupToolDetail,
		reasoningVisible: checkBoolean(
			(raw as Record<string, unknown>).reasoningVisible ?? true,
			'preferences.reasoningVisible',
		),
		recapEnabled: checkBoolean(raw.recapEnabled ?? true, 'preferences.recapEnabled'),
		autoTitleMode: autoTitleMode as BackupAutoTitleMode,
		titleModel: titleModel as string,
		chatExecutionType: chatExecutionType as BackupChatExecution,
	};
}

function validateShortcuts(raw: unknown): ShortcutBackup {
	if (!isObject(raw)) reject('Invalid shortcuts: expected object');
	const out: ShortcutBackup = {};
	for (const [id, value] of Object.entries(raw)) {
		if (!KNOWN_ACTION_IDS.has(id)) reject(`Unknown shortcut action: ${id}`);
		if (value === null) {
			out[id] = null;
		} else if (typeof value === 'string' && value.length > 0 && value.length <= 64) {
			out[id] = value;
		} else {
			reject(`Invalid shortcut binding for ${id}`);
		}
	}
	return out;
}

function validateBehavior(raw: unknown): BehaviorBackup {
	if (!isObject(raw)) reject('Invalid behavior: expected object');
	checkNoUnknownKeys(raw, BEHAVIOR_KEYS, 'behavior');
	if (!PAGE_SIZE_OPTIONS.includes(raw.pageSize as number)) {
		reject('Invalid behavior.pageSize');
	}
	return {
		pageSize: raw.pageSize as number,
		streamFollow: checkBoolean(raw.streamFollow, 'behavior.streamFollow'),
		reduceMotion: checkBoolean(raw.reduceMotion, 'behavior.reduceMotion'),
	};
}

/** Validate a parsed backup document; rejects unknown versions and keys. */
export function validateBackupDocument(raw: unknown): SettingsBackup {
	if (!isObject(raw)) reject('Invalid backup: expected object');
	const keys = Object.keys(raw);
	for (const key of keys) {
		if (key !== 'version' && key !== 'preferences' && key !== 'shortcuts' && key !== 'behavior') {
			reject(`Unknown backup key: ${key}`);
		}
	}
	if (raw.version !== BACKUP_VERSION) {
		reject(`Unsupported backup version: ${String(raw.version)}`);
	}
	return {
		version: BACKUP_VERSION,
		preferences: validatePreferences(raw.preferences),
		shortcuts: validateShortcuts(raw.shortcuts),
		behavior: validateBehavior(raw.behavior),
	};
}

/** Parse backup file text into a validated document. */
export function parseBackupDocument(text: string): SettingsBackup {
	let raw: unknown;
	try {
		raw = JSON.parse(text) as unknown;
	} catch {
		reject('Invalid backup: not JSON');
	}
	return validateBackupDocument(raw);
}

/** Serialize a backup document for browser download. */
export function serializeBackupDocument(backup: SettingsBackup): string {
	return JSON.stringify(backup, null, 2);
}

/** Dated download filename so repeated exports stay distinguishable. */
export function backupFilename(now: Date = new Date()): string {
	const day = now.toISOString().slice(0, 10);
	return `wf-settings-${day}.json`;
}

/** One-line summary of what an import will replace. */
export function describeBackup(backup: SettingsBackup): string {
	const shortcutCount = Object.keys(backup.shortcuts).length;
	return t('page.settings.backupSummary', {
		theme: backup.preferences.theme,
		density: backup.preferences.density,
		count: shortcutCount,
		page: backup.behavior.pageSize,
	});
}
