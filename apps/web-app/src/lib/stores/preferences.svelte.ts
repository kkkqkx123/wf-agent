import { browser } from '$app/env';
import { parseToolOutputDetail } from '#lib/config/tool-output';
import type { ToolOutputDetail } from '#lib/config/tool-output';
import type { LocalPreferencesBackup } from '#lib/services/portability';
import { validateCustomTheme } from '#lib/theme/custom-theme';

/**
 * Local first-paint appearance track: theme, density, and shell geometry
 * under the `wf-ui-preferences` key. Applied before first paint so the UI
 * never flashes; cross-device behavior lives in the server preference
 * document (`services/preferences.ts`) instead.
 */

export type ThemeMode = 'light' | 'dark' | 'system';
export type ThemePreset = 'default' | 'paper' | 'slate' | 'warm' | 'custom';
export type AccentColor = 'orange' | 'blue' | 'violet' | 'green';
export type Density = 'compact' | 'default' | 'comfortable';
export type FontSize = 'small' | 'default' | 'large';

/** User-imported palette. Tokens are CSS custom properties without the `--` prefix. */
export interface CustomTheme {
	name: string;
	mode: 'light' | 'dark';
	tokens: Record<string, string>;
}
export type MinimapMode = 'auto' | 'on' | 'off';
/** Floating execution graph size in the inspector. */
export type ExecutionFloatSize = 'compact' | 'standard';
/** Automatic session title mode: `truncate` is the default. */
export type AutoTitleMode = 'off' | 'truncate' | 'llm';
/** Default composer executor for new chat sessions. Tree shares the chat executor. */
export type ChatExecutionPreference = 'agent' | 'workflow' | 'chat' | 'tree';

/**
 * Absolute floor for programmatic widths. Interactive resizing floors higher,
 * at the measured label width (see Sidebar), so this only binds explicit
 * keyboard steps: chrome (56) plus room for a few CJK characters. Anything
 * narrower should use the collapsed rail instead.
 */
export const SIDEBAR_WIDTH_MIN = 120;
export const SIDEBAR_WIDTH_MAX = 360;

/** The inspector pane is resized by dragging its edge; this is its floor and
 * ceiling, and the ceiling is wide enough to host the execution graph while
 * leaving the list usable. */
export const INSPECTOR_WIDTH_MIN = 240;
export const INSPECTOR_WIDTH_MAX = 720;
export const INSPECTOR_WIDTH_DEFAULT = 360;

const STORAGE_KEY = 'wf-ui-preferences';

interface PersistedPreferences {
	theme?: ThemeMode;
	themePreset?: ThemePreset;
	accent?: AccentColor;
	customTheme?: CustomTheme | null;
	density?: Density;
	fontSize?: FontSize;
	sidebarCollapsed?: boolean;
	sidebarWidth?: number;
	inspectorWidth?: number;
	inspectorPinned?: boolean;
	minimapMode?: MinimapMode;
	executionFloatExpanded?: boolean;
	executionFloatHidden?: boolean;
	executionFloatLegend?: boolean;
	executionFloatSize?: ExecutionFloatSize;
	editorFontSize?: number;
	editorWordWrap?: boolean;
	editorFormatOnSave?: boolean;
	editorCodeActionsOnSave?: boolean;
	toolOutputPreviews?: boolean;
	toolOutputDetail?: ToolOutputDetail;
	reasoningVisible?: boolean;
	recapEnabled?: boolean;
	autoTitleMode?: AutoTitleMode;
	titleModel?: string;
	chatExecutionType?: ChatExecutionPreference;
}

export const EDITOR_FONT_SIZE_MIN = 10;
export const EDITOR_FONT_SIZE_MAX = 24;
export const EDITOR_FONT_SIZE_DEFAULT = 13;

const FONT_SIZE_SCALE: Record<FontSize, number> = {
	small: 0.94,
	default: 1,
	large: 1.06,
};

/** Spacing scale per density; type size is controlled separately. */
const DENSITY_SCALE: Record<Density, number> = {
	compact: 0.92,
	default: 1,
	comfortable: 1.08,
};

function read(): PersistedPreferences {
	if (!browser) return {};
	try {
		const raw = localStorage.getItem(STORAGE_KEY);
		return raw ? (JSON.parse(raw) as PersistedPreferences) : {};
	} catch {
		return {};
	}
}

class PreferencesStore {
	theme = $state<ThemeMode>('system');
	themePreset = $state<ThemePreset>('default');
	accent = $state<AccentColor>('orange');
	customTheme = $state<CustomTheme | null>(null);
	density = $state<Density>('default');
	fontSize = $state<FontSize>('default');
	sidebarCollapsed = $state(false);
	sidebarWidth = $state(212);
	inspectorWidth = $state(INSPECTOR_WIDTH_DEFAULT);
	inspectorPinned = $state(false);
	minimapMode = $state<MinimapMode>('auto');
	executionFloatExpanded = $state(false);
	executionFloatHidden = $state(false);
	executionFloatLegend = $state(false);
	executionFloatSize = $state<ExecutionFloatSize>('standard');
	editorFontSize = $state(EDITOR_FONT_SIZE_DEFAULT);
	editorWordWrap = $state(false);
	editorFormatOnSave = $state(false);
	editorCodeActionsOnSave = $state(false);
	toolOutputPreviews = $state(true);
	toolOutputDetail = $state<ToolOutputDetail>('balanced');
	reasoningVisible = $state(true);
	recapEnabled = $state(true);
	autoTitleMode = $state<AutoTitleMode>('truncate');
	titleModel = $state('');
	chatExecutionType = $state<ChatExecutionPreference>('agent');

	constructor() {
		const stored = read();
		if (stored.theme === 'light' || stored.theme === 'dark' || stored.theme === 'system') {
			this.theme = stored.theme;
		}
		if (
			stored.themePreset === 'default' ||
			stored.themePreset === 'paper' ||
			stored.themePreset === 'slate' ||
			stored.themePreset === 'warm' ||
			stored.themePreset === 'custom'
		) {
			this.themePreset = stored.themePreset;
		}
		if (
			stored.accent === 'orange' ||
			stored.accent === 'blue' ||
			stored.accent === 'violet' ||
			stored.accent === 'green'
		) {
			this.accent = stored.accent;
		}
		if (stored.customTheme && validateCustomTheme(stored.customTheme)) {
			this.customTheme = stored.customTheme;
		}
		if (
			stored.density === 'compact' ||
			stored.density === 'default' ||
			stored.density === 'comfortable'
		) {
			this.density = stored.density;
		}
		if (
			stored.fontSize === 'small' ||
			stored.fontSize === 'default' ||
			stored.fontSize === 'large'
		) {
			this.fontSize = stored.fontSize;
		} else if (stored.density === 'compact') {
			this.fontSize = 'small';
		} else if (stored.density === 'comfortable') {
			this.fontSize = 'large';
		}
		if (typeof stored.sidebarCollapsed === 'boolean') {
			this.sidebarCollapsed = stored.sidebarCollapsed;
		}
		if (typeof stored.sidebarWidth === 'number' && Number.isFinite(stored.sidebarWidth)) {
			this.sidebarWidth = clampSidebarWidth(stored.sidebarWidth);
		}
		if (typeof stored.inspectorWidth === 'number' && Number.isFinite(stored.inspectorWidth)) {
			this.inspectorWidth = clampInspectorWidth(stored.inspectorWidth);
		}
		if (typeof stored.inspectorPinned === 'boolean') {
			this.inspectorPinned = stored.inspectorPinned;
		}
		if (
			stored.minimapMode === 'auto' ||
			stored.minimapMode === 'on' ||
			stored.minimapMode === 'off'
		) {
			this.minimapMode = stored.minimapMode;
		}
		if (typeof stored.executionFloatExpanded === 'boolean') {
			this.executionFloatExpanded = stored.executionFloatExpanded;
		}
		if (typeof stored.executionFloatHidden === 'boolean') {
			this.executionFloatHidden = stored.executionFloatHidden;
		}
		if (typeof stored.executionFloatLegend === 'boolean') {
			this.executionFloatLegend = stored.executionFloatLegend;
		}
		if (stored.executionFloatSize === 'compact' || stored.executionFloatSize === 'standard') {
			this.executionFloatSize = stored.executionFloatSize;
		}
		if (typeof stored.editorFontSize === 'number' && Number.isFinite(stored.editorFontSize)) {
			this.editorFontSize = clampEditorFontSize(stored.editorFontSize);
		}
		if (typeof stored.editorWordWrap === 'boolean') {
			this.editorWordWrap = stored.editorWordWrap;
		}
		if (typeof stored.editorFormatOnSave === 'boolean') {
			this.editorFormatOnSave = stored.editorFormatOnSave;
		}
		if (typeof stored.editorCodeActionsOnSave === 'boolean') {
			this.editorCodeActionsOnSave = stored.editorCodeActionsOnSave;
		}
		if (typeof stored.toolOutputPreviews === 'boolean') {
			this.toolOutputPreviews = stored.toolOutputPreviews;
		}
		if (stored.toolOutputDetail !== undefined) {
			this.toolOutputDetail = parseToolOutputDetail(stored.toolOutputDetail);
		}
		if (typeof stored.reasoningVisible === 'boolean') {
			this.reasoningVisible = stored.reasoningVisible;
		}
		if (typeof stored.recapEnabled === 'boolean') {
			this.recapEnabled = stored.recapEnabled;
		}
		if (
			stored.autoTitleMode === 'off' ||
			stored.autoTitleMode === 'truncate' ||
			stored.autoTitleMode === 'llm'
		) {
			this.autoTitleMode = stored.autoTitleMode;
		}
		if (typeof stored.titleModel === 'string') {
			this.titleModel = stored.titleModel;
		}
		if (
			stored.chatExecutionType === 'agent' ||
			stored.chatExecutionType === 'workflow' ||
			stored.chatExecutionType === 'chat' ||
			stored.chatExecutionType === 'tree'
		) {
			this.chatExecutionType = stored.chatExecutionType;
		}
	}

	get fontScale(): number {
		return FONT_SIZE_SCALE[this.fontSize];
	}

	get spacingScale(): number {
		return DENSITY_SCALE[this.density];
	}

	setTheme(mode: ThemeMode): void {
		this.theme = mode;
		this.persist();
	}

	setThemePreset(preset: ThemePreset): void {
		this.themePreset = preset;
		this.persist();
	}

	setAccent(accent: AccentColor): void {
		this.accent = accent;
		this.persist();
	}

	setCustomTheme(theme: CustomTheme | null): void {
		this.customTheme = theme;
		this.themePreset = theme ? 'custom' : 'default';
		this.persist();
	}

	setFontSize(fontSize: FontSize): void {
		this.fontSize = fontSize;
		this.persist();
	}

	setDensity(density: Density): void {
		this.density = density;
		this.persist();
	}

	toggleSidebar(): void {
		this.sidebarCollapsed = !this.sidebarCollapsed;
		this.persist();
	}

	setSidebarWidth(width: number): void {
		this.sidebarWidth = clampSidebarWidth(width);
		this.persist();
	}

	setInspectorWidth(width: number): void {
		this.inspectorWidth = clampInspectorWidth(width);
		this.persist();
	}

	toggleInspectorPinned(): void {
		this.inspectorPinned = !this.inspectorPinned;
		this.persist();
	}

	setMinimapMode(mode: MinimapMode): void {
		this.minimapMode = mode;
		this.persist();
	}

	setExecutionFloatExpanded(expanded: boolean): void {
		this.executionFloatExpanded = expanded;
		this.persist();
	}

	setExecutionFloatHidden(hidden: boolean): void {
		this.executionFloatHidden = hidden;
		this.persist();
	}

	setExecutionFloatLegend(open: boolean): void {
		this.executionFloatLegend = open;
		this.persist();
	}

	setExecutionFloatSize(size: ExecutionFloatSize): void {
		this.executionFloatSize = size;
		this.persist();
	}

	setEditorFontSize(size: number): void {
		this.editorFontSize = clampEditorFontSize(size);
		this.persist();
	}

	setEditorWordWrap(enabled: boolean): void {
		this.editorWordWrap = enabled;
		this.persist();
	}

	setEditorFormatOnSave(enabled: boolean): void {
		this.editorFormatOnSave = enabled;
		this.persist();
	}

	setEditorCodeActionsOnSave(enabled: boolean): void {
		this.editorCodeActionsOnSave = enabled;
		this.persist();
	}

	setToolOutputPreviews(enabled: boolean): void {
		this.toolOutputPreviews = enabled;
		this.persist();
	}

	setToolOutputDetail(detail: ToolOutputDetail): void {
		this.toolOutputDetail = parseToolOutputDetail(detail);
		this.persist();
	}

	setReasoningVisible(visible: boolean): void {
		this.reasoningVisible = visible;
		this.persist();
	}

	setRecapEnabled(enabled: boolean): void {
		this.recapEnabled = enabled;
		this.persist();
	}

	setAutoTitleMode(mode: AutoTitleMode): void {
		this.autoTitleMode = mode;
		this.persist();
	}

	setTitleModel(model: string): void {
		this.titleModel = model;
		this.persist();
	}

	setChatExecutionType(executionType: ChatExecutionPreference): void {
		this.chatExecutionType = executionType;
		this.persist();
	}

	/** Rotate the tool output detail preset: compact, balanced, verbose. */
	cycleToolOutputDetail(): void {
		const order: ToolOutputDetail[] = ['compact', 'balanced', 'verbose'];
		const index = order.indexOf(this.toolOutputDetail);
		this.setToolOutputDetail(order[(index + 1) % order.length]);
	}

	/** Replace every local field from a validated backup and persist.
	 * Fields absent from an older backup fall back to their defaults. */
	applyBackup(backup: LocalPreferencesBackup): void {
		this.theme = backup.theme;
		this.themePreset = backup.themePreset ?? 'default';
		this.accent = backup.accent ?? 'orange';
		this.customTheme = backup.customTheme ?? null;
		this.density = backup.density;
		this.fontSize = backup.fontSize ?? 'default';
		this.sidebarCollapsed = backup.sidebarCollapsed;
		this.sidebarWidth = clampSidebarWidth(backup.sidebarWidth);
		this.inspectorWidth = clampInspectorWidth(backup.inspectorWidth);
		this.inspectorPinned = backup.inspectorPinned;
		this.minimapMode = backup.minimapMode;
		this.executionFloatExpanded = backup.executionFloatExpanded ?? false;
		this.executionFloatHidden = backup.executionFloatHidden ?? false;
		this.executionFloatLegend = backup.executionFloatLegend ?? false;
		this.executionFloatSize = backup.executionFloatSize ?? 'standard';
		this.editorFontSize = clampEditorFontSize(backup.editorFontSize ?? EDITOR_FONT_SIZE_DEFAULT);
		this.editorWordWrap = backup.editorWordWrap ?? false;
		this.editorFormatOnSave = backup.editorFormatOnSave ?? false;
		this.editorCodeActionsOnSave = backup.editorCodeActionsOnSave ?? false;
		this.toolOutputPreviews = backup.toolOutputPreviews;
		this.toolOutputDetail = parseToolOutputDetail(backup.toolOutputDetail);
		this.reasoningVisible = backup.reasoningVisible;
		this.recapEnabled = backup.recapEnabled ?? true;
		this.autoTitleMode = backup.autoTitleMode ?? 'truncate';
		this.titleModel = backup.titleModel ?? '';
		this.chatExecutionType = backup.chatExecutionType;
		this.persist();
	}

	private persist(): void {
		if (!browser) return;
		try {
			localStorage.setItem(
				STORAGE_KEY,
				JSON.stringify({
					theme: this.theme,
					themePreset: this.themePreset,
					accent: this.accent,
					customTheme: this.customTheme,
					density: this.density,
					fontSize: this.fontSize,
					sidebarCollapsed: this.sidebarCollapsed,
					sidebarWidth: this.sidebarWidth,
					inspectorWidth: this.inspectorWidth,
					inspectorPinned: this.inspectorPinned,
					minimapMode: this.minimapMode,
					executionFloatExpanded: this.executionFloatExpanded,
					executionFloatHidden: this.executionFloatHidden,
					executionFloatLegend: this.executionFloatLegend,
					executionFloatSize: this.executionFloatSize,
					editorFontSize: this.editorFontSize,
					editorWordWrap: this.editorWordWrap,
					editorFormatOnSave: this.editorFormatOnSave,
					editorCodeActionsOnSave: this.editorCodeActionsOnSave,
					toolOutputPreviews: this.toolOutputPreviews,
					toolOutputDetail: this.toolOutputDetail,
					reasoningVisible: this.reasoningVisible,
					recapEnabled: this.recapEnabled,
					autoTitleMode: this.autoTitleMode,
					titleModel: this.titleModel,
					chatExecutionType: this.chatExecutionType,
				} satisfies PersistedPreferences),
			);
		} catch {
			// Storage may be unavailable; in-memory preferences still work.
		}
	}
}

function clampSidebarWidth(width: number): number {
	return Math.min(SIDEBAR_WIDTH_MAX, Math.max(SIDEBAR_WIDTH_MIN, Math.round(width)));
}

function clampInspectorWidth(width: number): number {
	return Math.min(INSPECTOR_WIDTH_MAX, Math.max(INSPECTOR_WIDTH_MIN, Math.round(width)));
}

function clampEditorFontSize(size: number): number {
	return Math.min(EDITOR_FONT_SIZE_MAX, Math.max(EDITOR_FONT_SIZE_MIN, Math.round(size)));
}

export const preferences = new PreferencesStore();
