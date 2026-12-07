/**
 * Declarative catalog of application shortcuts. Every shortcut lives here
 * once: the help overlay, the settings editor and the active key handlers
 * all derive from these rows, so remapping a shortcut never desyncs the
 * displays from the behavior.
 */

export type ShortcutScope = 'global' | 'canvas' | 'ide';

import { t } from '#lib/i18n';

export interface ShortcutAction {
	/** Stable identifier used by overrides storage. */
	id: string;
	/** Human label shown in settings and help. */
	label: string;
	/** Default binding in TanStack hotkey notation ('Mod' = Cmd on mac). */
	defaultKeys: string;
	/** Where the shortcut is active. */
	scope: ShortcutScope;
}

export const SHORTCUT_ACTIONS: ShortcutAction[] = [
	// Global (app shell / transcript).
	{ id: 'app.help', label: t('domain.shortcuts.appHelp'), defaultKeys: 'F1', scope: 'global' },
	{
		id: 'app.commandPalette',
		label: t('domain.shortcuts.appCommandPalette'),
		defaultKeys: 'Mod+K',
		scope: 'global',
	},
	{
		id: 'app.quickSettings',
		label: t('domain.shortcuts.appQuickSettings'),
		defaultKeys: 'Mod+,',
		scope: 'global',
	},
	{
		id: 'transcript.toTop',
		label: t('domain.shortcuts.transcriptToTop'),
		defaultKeys: 'Mod+Home',
		scope: 'global',
	},
	{
		id: 'transcript.toBottom',
		label: t('domain.shortcuts.transcriptToBottom'),
		defaultKeys: 'Mod+End',
		scope: 'global',
	},
	{
		id: 'transcript.anchorNext',
		label: t('domain.shortcuts.transcriptAnchorNext'),
		defaultKeys: 'Mod+]',
		scope: 'global',
	},
	{
		id: 'transcript.anchorPrev',
		label: t('domain.shortcuts.transcriptAnchorPrev'),
		defaultKeys: 'Mod+[',
		scope: 'global',
	},
	{
		id: 'transcript.detailLevel',
		label: t('domain.shortcuts.transcriptDetailLevel'),
		defaultKeys: 'Mod+d',
		scope: 'global',
	},
	// Graph canvas.
	{
		id: 'canvas.fit',
		label: t('domain.shortcuts.canvasFit'),
		defaultKeys: 'f',
		scope: 'canvas',
	},
	{
		id: 'canvas.relayout',
		label: t('domain.shortcuts.canvasRelayout'),
		defaultKeys: 'r',
		scope: 'canvas',
	},
	{
		id: 'canvas.zoomIn',
		label: t('domain.shortcuts.canvasZoomIn'),
		defaultKeys: '+',
		scope: 'canvas',
	},
	{
		id: 'canvas.zoomOut',
		label: t('domain.shortcuts.canvasZoomOut'),
		defaultKeys: '-',
		scope: 'canvas',
	},
	{
		id: 'canvas.focusSelected',
		label: t('domain.shortcuts.canvasFocusSelected'),
		defaultKeys: 'c',
		scope: 'canvas',
	},
	{
		id: 'canvas.toggleEdit',
		label: t('domain.shortcuts.canvasToggleEdit'),
		defaultKeys: 'e',
		scope: 'canvas',
	},
	{
		id: 'canvas.exitEdit',
		label: t('domain.shortcuts.canvasExitEdit'),
		defaultKeys: 'Escape',
		scope: 'canvas',
	},
	{
		id: 'canvas.saveDraft',
		label: t('domain.shortcuts.canvasSaveDraft'),
		defaultKeys: 'Mod+s',
		scope: 'canvas',
	},
	{
		id: 'canvas.undo',
		label: t('domain.shortcuts.canvasUndo'),
		defaultKeys: 'Mod+z',
		scope: 'canvas',
	},
	{
		id: 'canvas.redo',
		label: t('domain.shortcuts.canvasRedo'),
		defaultKeys: 'Shift+Mod+z',
		scope: 'canvas',
	},
	{
		id: 'canvas.selectAll',
		label: t('domain.shortcuts.canvasSelectAll'),
		defaultKeys: 'Mod+a',
		scope: 'canvas',
	},
	{
		id: 'canvas.deleteSelection',
		label: t('domain.shortcuts.canvasDeleteSelection'),
		defaultKeys: 'Delete',
		scope: 'canvas',
	},
	{
		id: 'canvas.nextNode',
		label: t('domain.shortcuts.canvasNextNode'),
		defaultKeys: 'n',
		scope: 'canvas',
	},
	{
		id: 'canvas.prevNode',
		label: t('domain.shortcuts.canvasPrevNode'),
		defaultKeys: 'p',
		scope: 'canvas',
	},
	{
		id: 'canvas.toggleLogs',
		label: t('domain.shortcuts.canvasToggleLogs'),
		defaultKeys: 'l',
		scope: 'canvas',
	},
	{
		id: 'canvas.toggleFilters',
		label: t('domain.shortcuts.canvasToggleFilters'),
		defaultKeys: '/',
		scope: 'canvas',
	},
	// IDE (lightweight workspace editor).
	{
		id: 'ide.saveFile',
		label: t('domain.shortcuts.ideSaveFile'),
		defaultKeys: 'Mod+s',
		scope: 'ide',
	},
	{
		id: 'ide.saveAll',
		label: t('domain.shortcuts.ideSaveAll'),
		defaultKeys: 'Shift+Mod+s',
		scope: 'ide',
	},
	{
		id: 'ide.closeTab',
		label: t('domain.shortcuts.ideCloseTab'),
		defaultKeys: 'Mod+w',
		scope: 'ide',
	},
	{
		id: 'ide.reopenClosed',
		label: t('domain.shortcuts.ideReopenClosed'),
		defaultKeys: 'Shift+Mod+t',
		scope: 'ide',
	},
	{
		id: 'ide.toggleSidebar',
		label: t('domain.shortcuts.ideToggleSidebar'),
		defaultKeys: 'Mod+b',
		scope: 'ide',
	},
	{
		id: 'ide.toggleTerminal',
		label: t('domain.shortcuts.ideToggleTerminal'),
		defaultKeys: 'Mod+j',
		scope: 'ide',
	},
	{
		id: 'ide.quickOpen',
		label: t('domain.shortcuts.ideQuickOpen'),
		defaultKeys: 'Mod+p',
		scope: 'ide',
	},
	{
		id: 'ide.contentSearch',
		label: t('domain.shortcuts.ideContentSearch'),
		defaultKeys: 'Shift+Mod+f',
		scope: 'ide',
	},
	{
		id: 'ide.revealInTree',
		label: t('domain.shortcuts.ideRevealInTree'),
		defaultKeys: 'Shift+Mod+e',
		scope: 'ide',
	},
	{
		id: 'ide.copyPath',
		label: t('domain.shortcuts.ideCopyPath'),
		defaultKeys: 'Shift+Mod+c',
		scope: 'ide',
	},
	{
		id: 'ide.cut',
		label: t('domain.shortcuts.ideCut'),
		defaultKeys: 'Mod+x',
		scope: 'ide',
	},
	{
		id: 'ide.copy',
		label: t('domain.shortcuts.ideCopy'),
		defaultKeys: 'Mod+c',
		scope: 'ide',
	},
	{
		id: 'ide.paste',
		label: t('domain.shortcuts.idePaste'),
		defaultKeys: 'Mod+v',
		scope: 'ide',
	},
	{
		id: 'ide.selectAll',
		label: t('domain.shortcuts.ideSelectAll'),
		defaultKeys: 'Mod+a',
		scope: 'ide',
	},
	{
		id: 'ide.clearSelection',
		label: t('domain.shortcuts.ideClearSelection'),
		defaultKeys: 'Escape',
		scope: 'ide',
	},
	{
		id: 'ide.upload',
		label: t('domain.shortcuts.ideUpload'),
		defaultKeys: 'Shift+Mod+u',
		scope: 'ide',
	},
	{
		id: 'ide.download',
		label: t('domain.shortcuts.ideDownload'),
		defaultKeys: 'Shift+Mod+d',
		scope: 'ide',
	},
	{
		id: 'ide.toggleHistory',
		label: t('domain.shortcuts.ideToggleHistory'),
		defaultKeys: 'Shift+Mod+h',
		scope: 'ide',
	},
	{
		id: 'ide.nextChange',
		label: t('domain.shortcuts.ideNextChange'),
		defaultKeys: 'Alt+ArrowDown',
		scope: 'ide',
	},
	{
		id: 'ide.prevChange',
		label: t('domain.shortcuts.idePrevChange'),
		defaultKeys: 'Alt+ArrowUp',
		scope: 'ide',
	},
	{
		id: 'ide.viewDiff',
		label: t('domain.shortcuts.ideViewDiff'),
		defaultKeys: 'Shift+Mod+g',
		scope: 'ide',
	},
	{
		id: 'ide.splitEditorRight',
		label: t('domain.shortcuts.ideSplitEditorRight'),
		defaultKeys: 'Mod+\\',
		scope: 'ide',
	},
	{
		id: 'ide.splitEditorDown',
		label: t('domain.shortcuts.ideSplitEditorDown'),
		defaultKeys: 'Mod+Alt+\\',
		scope: 'ide',
	},
	{
		id: 'ide.closeEditorGroup',
		label: t('domain.shortcuts.ideCloseEditorGroup'),
		defaultKeys: 'Shift+Mod+w',
		scope: 'ide',
	},
];

export function shortcutActionById(id: string): ShortcutAction | undefined {
	return SHORTCUT_ACTIONS.find((action) => action.id === id);
}

/** Help rows for one scope, derived from the catalog. */
export function shortcutHelpRows(scope: ShortcutScope): Array<{ keys: string; action: string }> {
	return SHORTCUT_ACTIONS.filter((action) => action.scope === scope).map((action) => ({
		keys: action.defaultKeys,
		action: action.label,
	}));
}
