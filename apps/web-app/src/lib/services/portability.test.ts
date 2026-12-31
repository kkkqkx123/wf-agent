import { describe, expect, it } from 'vitest';
import {
	BACKUP_VERSION,
	describeBackup,
	parseBackupDocument,
	serializeBackupDocument,
	validateBackupDocument,
	type SettingsBackup,
} from '#lib/services/portability';

function validBackup(): SettingsBackup {
	return {
		version: 1,
		preferences: {
			theme: 'dark',
			themePreset: 'slate',
			accent: 'blue',
			customTheme: null,
			density: 'default',
			fontSize: 'default',
			sidebarCollapsed: false,
			sidebarWidth: 240,
			inspectorWidth: 360,
			inspectorPinned: false,
			minimapMode: 'auto',
			executionFloatExpanded: true,
			executionFloatHidden: false,
			executionFloatLegend: true,
			executionFloatSize: 'compact',
			editorFontSize: 14,
			editorWordWrap: true,
			editorFormatOnSave: true,
			editorCodeActionsOnSave: false,
			toolOutputPreviews: true,
			toolOutputDetail: 'balanced',
			reasoningVisible: true,
			recapEnabled: false,
			autoTitleMode: 'llm',
			titleModel: 'glm-5',
			chatExecutionType: 'agent',
		},
		shortcuts: { 'app.commandPalette': 'Mod+K' },
		behavior: {
			pageSize: 50,
			streamFollow: true,
			reduceMotion: false,
		},
	};
}

describe('settings backup roundtrip', () => {
	it('serializes and parses back to the same document', () => {
		const backup = validBackup();
		const parsed = parseBackupDocument(serializeBackupDocument(backup));
		expect(parsed).toEqual(backup);
		expect(parsed.version).toBe(BACKUP_VERSION);
	});

	it('summarizes the replaced sections', () => {
		expect(describeBackup(validBackup())).toContain('Appearance');
	});
});

describe('settings backup compatibility', () => {
	/** Preferences subset the first release exported; newer fields absent. */
	function legacyPreferences(): Record<string, unknown> {
		const { preferences } = validBackup();
		return {
			theme: preferences.theme,
			density: preferences.density,
			sidebarCollapsed: preferences.sidebarCollapsed,
			sidebarWidth: preferences.sidebarWidth,
			inspectorWidth: preferences.inspectorWidth,
			inspectorPinned: preferences.inspectorPinned,
			minimapMode: preferences.minimapMode,
			toolOutputPreviews: preferences.toolOutputPreviews,
			toolOutputDetail: preferences.toolOutputDetail,
			reasoningVisible: preferences.reasoningVisible,
			chatExecutionType: preferences.chatExecutionType,
		};
	}

	it('fills fields missing from older backups with defaults', () => {
		const backup = validBackup();
		const parsed = validateBackupDocument({ ...backup, preferences: legacyPreferences() });
		expect(parsed.preferences.themePreset).toBe('default');
		expect(parsed.preferences.accent).toBe('orange');
		expect(parsed.preferences.customTheme).toBeNull();
		expect(parsed.preferences.executionFloatExpanded).toBe(false);
		expect(parsed.preferences.executionFloatHidden).toBe(false);
		expect(parsed.preferences.executionFloatLegend).toBe(false);
		expect(parsed.preferences.executionFloatSize).toBe('standard');
		expect(parsed.preferences.editorFontSize).toBe(13);
		expect(parsed.preferences.editorWordWrap).toBe(false);
		expect(parsed.preferences.recapEnabled).toBe(true);
		expect(parsed.preferences.autoTitleMode).toBe('truncate');
		expect(parsed.preferences.titleModel).toBe('');
	});

	it('still defaults missing reasoning visibility for old backups', () => {
		const backup = validBackup();
		const legacy = legacyPreferences();
		delete legacy.reasoningVisible;
		const parsed = validateBackupDocument({ ...backup, preferences: legacy });
		expect(parsed.preferences.reasoningVisible).toBe(true);
	});

	it('rejects an invalid custom theme payload', () => {
		const backup = validBackup();
		const raw = {
			...backup,
			preferences: {
				...backup.preferences,
				customTheme: { name: 'x', mode: 'neon', tokens: {} },
			},
		};
		expect(() => validateBackupDocument(raw)).toThrow(/customTheme/);
	});

	it('rejects an out-of-range editor font size', () => {
		const backup = validBackup();
		const raw = {
			...backup,
			preferences: { ...backup.preferences, editorFontSize: 40 },
		};
		expect(() => validateBackupDocument(raw)).toThrow(/editorFontSize/);
	});
});

describe('settings backup rejection', () => {
	it('rejects unknown versions', () => {
		const backup = { ...validBackup(), version: 2 };
		expect(() => validateBackupDocument(backup)).toThrow(/version/i);
	});

	it('rejects unknown top-level keys', () => {
		const backup = { ...validBackup(), extra: 1 };
		expect(() => validateBackupDocument(backup)).toThrow(/Unknown backup key/);
	});

	it('rejects unknown preference keys', () => {
		const backup = validBackup();
		const raw = {
			...backup,
			preferences: { ...backup.preferences, language: 'en' },
		};
		expect(() => validateBackupDocument(raw)).toThrow(/preferences/);
	});

	it('rejects mistyped behavior values', () => {
		const backup = validBackup();
		const raw = {
			...backup,
			behavior: { ...backup.behavior, pageSize: 'fifty' },
		};
		expect(() => validateBackupDocument(raw)).toThrow(/pageSize/);
	});

	it('rejects unknown shortcut actions', () => {
		const backup = validBackup();
		const raw = { ...backup, shortcuts: { 'nope.action': 'Ctrl+X' } };
		expect(() => validateBackupDocument(raw)).toThrow(/shortcut/i);
	});

	it('accepts the absolute sidebar floor but rejects anything below it', () => {
		const narrow = validBackup();
		const narrowRaw = {
			...narrow,
			preferences: { ...narrow.preferences, sidebarWidth: 120 },
		};
		expect(validateBackupDocument(narrowRaw).preferences.sidebarWidth).toBe(120);
		const tooNarrow = validBackup();
		const tooNarrowRaw = {
			...tooNarrow,
			preferences: { ...tooNarrow.preferences, sidebarWidth: 80 },
		};
		expect(() => validateBackupDocument(tooNarrowRaw)).toThrow(/sidebarWidth/);
	});

	it('rejects non-JSON text', () => {
		expect(() => parseBackupDocument('not json {')).toThrow(/JSON/);
	});

	it('defaults missing reasoning visibility to shown for old backups', () => {
		const backup = validBackup();
		const { reasoningVisible, ...rest } = backup.preferences;
		void reasoningVisible;
		const parsed = validateBackupDocument({ ...backup, preferences: rest });
		expect(parsed.preferences.reasoningVisible).toBe(true);
	});

	it('falls back nothing: corrupt input throws instead of repairing', () => {
		expect(() => validateBackupDocument(null)).toThrow();
		expect(() => validateBackupDocument({})).toThrow();
	});
});
