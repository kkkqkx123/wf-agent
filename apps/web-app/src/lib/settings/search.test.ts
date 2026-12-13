import { describe, expect, it } from 'vitest';
import type { MessageKey } from '#lib/i18n';
import { searchSettings } from './search';
import type { SettingsTopic } from './sections';

const topics: SettingsTopic[] = [
	{
		section: 'appearance',
		label: 'page.settings.theme',
		keywords: 'page.settings.keywords.theme',
	},
	{
		section: 'portability',
		label: 'page.settings.backup',
		keywords: 'page.settings.keywords.backup',
	},
];

const catalog: Record<string, string> = {
	'page.settings.theme': 'Theme 主题',
	'page.settings.keywords.theme': 'dark, dark mode, 暗色',
	'page.settings.backup': 'Backup 备份',
	'page.settings.keywords.backup': 'export, import, 导出',
};

const translate = (key: MessageKey): string => catalog[key] ?? '';

describe('searchSettings', () => {
	it('ignores a blank query', () => {
		expect(searchSettings('   ', translate, topics)).toEqual([]);
	});

	it('matches the visible label in either language', () => {
		expect(searchSettings('theme', translate, topics)).toEqual([
			{ section: 'appearance', label: 'page.settings.theme' },
		]);
		expect(searchSettings('备份', translate, topics)).toEqual([
			{ section: 'portability', label: 'page.settings.backup' },
		]);
	});

	it('matches extra keywords without leaking them into the result', () => {
		expect(searchSettings('dark mode', translate, topics)).toEqual([
			{ section: 'appearance', label: 'page.settings.theme' },
		]);
		expect(searchSettings('导出', translate, topics)).toEqual([
			{ section: 'portability', label: 'page.settings.backup' },
		]);
	});

	it('is case-insensitive and keeps topic order', () => {
		const hits = searchSettings('E', translate, topics);
		expect(hits.map((hit) => hit.label)).toEqual(['page.settings.theme', 'page.settings.backup']);
	});

	it('returns nothing when no label or keyword matches', () => {
		expect(searchSettings('zebra', translate, topics)).toEqual([]);
	});
});
