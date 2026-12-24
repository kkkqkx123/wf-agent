import type { MessageKey } from '#lib/i18n';
import type { IconName } from '#lib/ui/icons/paths';

/**
 * Settings sections in navigation order. Labels stay as keys so the list can be
 * rendered outside a component (search, deep links) without capturing a locale.
 */
export const SETTINGS_SECTIONS = [
	{ id: 'appearance', label: 'page.settings.appearance', icon: 'sun' },
	{ id: 'shortcuts', label: 'page.settings.shortcuts', icon: 'command' },
	{ id: 'execution', label: 'page.settings.executionDefaults', icon: 'activity' },
	{ id: 'notifications', label: 'page.settings.notifications', icon: 'bell' },
	{ id: 'workspace', label: 'page.settings.workspace', icon: 'sliders' },
	{ id: 'git', label: 'page.settings.gitTitle', icon: 'git-branch' },
	{ id: 'remote', label: 'page.settings.remoteServers', icon: 'monitor' },
	{ id: 'acp', label: 'page.settings.acpAgents', icon: 'cpu' },
	{ id: 'portability', label: 'page.settings.portability', icon: 'archive' },
] as const satisfies readonly { id: string; label: MessageKey; icon: IconName }[];

export type SettingsSectionId = (typeof SETTINGS_SECTIONS)[number]['id'];

export const SETTINGS_SECTION_IDS: readonly SettingsSectionId[] = SETTINGS_SECTIONS.map(
	(item) => item.id,
);

/** A searchable topic inside a section: visible label plus extra search terms. */
export interface SettingsTopic {
	section: SettingsSectionId;
	label: MessageKey;
	/** Catalog key holding the comma-separated extra search terms for a locale. */
	keywords: MessageKey;
}

/**
 * Topics the settings search covers. Keywords live in the message catalog so
 * each locale contributes its own synonyms instead of carrying them in code.
 */
export const SETTINGS_TOPICS: readonly SettingsTopic[] = [
	{
		section: 'acp',
		label: 'page.settings.acpAgents',
		keywords: 'page.settings.keywords.acpAgents',
	},
	{ section: 'appearance', label: 'page.settings.theme', keywords: 'page.settings.keywords.theme' },
	{
		section: 'appearance',
		label: 'page.settings.themePreset',
		keywords: 'page.settings.keywords.themePreset',
	},
	{
		section: 'appearance',
		label: 'page.settings.accent',
		keywords: 'page.settings.keywords.accent',
	},
	{
		section: 'appearance',
		label: 'page.settings.interfaceFontSize',
		keywords: 'page.settings.keywords.fontSize',
	},
	{
		section: 'appearance',
		label: 'page.settings.interfaceDensity',
		keywords: 'page.settings.keywords.density',
	},
	{
		section: 'appearance',
		label: 'page.settings.toolOutput',
		keywords: 'page.settings.keywords.toolOutput',
	},
	{
		section: 'appearance',
		label: 'page.settings.accessibility',
		keywords: 'page.settings.keywords.accessibility',
	},
	{
		section: 'shortcuts',
		label: 'page.settings.shortcuts',
		keywords: 'page.settings.keywords.shortcuts',
	},
	{
		section: 'execution',
		label: 'page.settings.executionDefaults',
		keywords: 'page.settings.keywords.execution',
	},
	{
		section: 'execution',
		label: 'page.settings.autoTitleMode',
		keywords: 'page.settings.keywords.autoTitle',
	},
	{
		section: 'execution',
		label: 'page.settings.paging',
		keywords: 'page.settings.keywords.paging',
	},
	{
		section: 'notifications',
		label: 'page.settings.notifications',
		keywords: 'page.settings.keywords.notifications',
	},
	{
		section: 'workspace',
		label: 'page.settings.collapseSidebar',
		keywords: 'page.settings.keywords.workspace',
	},
	{
		section: 'remote',
		label: 'page.settings.remoteServers',
		keywords: 'page.settings.keywords.remote',
	},
	{
		section: 'git',
		label: 'page.settings.gitTitle',
		keywords: 'page.settings.keywords.git',
	},
	{
		section: 'git',
		label: 'page.settings.git.forgesTitle',
		keywords: 'page.settings.keywords.gitForges',
	},
	{
		section: 'portability',
		label: 'page.settings.backup',
		keywords: 'page.settings.keywords.backup',
	},
	{
		section: 'portability',
		label: 'page.settings.retention',
		keywords: 'page.settings.keywords.retention',
	},
] as const satisfies readonly SettingsTopic[];

export function settingsSection(id: SettingsSectionId) {
	return SETTINGS_SECTIONS.find((item) => item.id === id) ?? SETTINGS_SECTIONS[0];
}

/** Section for a raw `?tab=` value; the first section hosts anything unknown. */
export function settingsSectionFromTab(tab: string | undefined): SettingsSectionId {
	return SETTINGS_SECTION_IDS.find((id) => id === tab) ?? SETTINGS_SECTIONS[0].id;
}
