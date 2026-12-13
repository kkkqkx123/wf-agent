import type { MessageKey } from '#lib/i18n';
import type { SettingsSectionId, SettingsTopic } from './sections';
import { SETTINGS_TOPICS } from './sections';

export interface SettingsSearchHit {
	section: SettingsSectionId;
	label: MessageKey;
}

/**
 * Matches a settings topic by its visible label and by the locale's extra
 * keywords. The translate function is injected so the search itself stays
 * free of the UI's locale plumbing.
 */
export function searchSettings(
	query: string,
	translate: (key: MessageKey) => string,
	topics: readonly SettingsTopic[] = SETTINGS_TOPICS,
): SettingsSearchHit[] {
	const needle = query.trim().toLowerCase();
	if (!needle) return [];
	return topics
		.filter((topic) => {
			if (translate(topic.label).toLowerCase().includes(needle)) return true;
			return keywordList(translate(topic.keywords)).some((keyword) =>
				keyword.toLowerCase().includes(needle),
			);
		})
		.map((topic) => ({ section: topic.section, label: topic.label }));
}

/** Locale keyword lists are comma-separated, so one catalog entry serves a topic. */
function keywordList(raw: string): string[] {
	return raw
		.split(',')
		.map((keyword) => keyword.trim())
		.filter((keyword) => keyword.length > 0);
}
