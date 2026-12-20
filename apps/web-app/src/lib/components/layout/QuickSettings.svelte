<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import Sheet from '#lib/ui/components/Sheet.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import {
		preferences,
		type AccentColor,
		type Density,
		type FontSize,
		type ThemeMode,
		type ThemePreset,
	} from '#lib/stores/preferences.svelte';
	import { ui } from '#lib/stores/ui.svelte';
	import { message, t } from '#lib/i18n';

	const THEME_OPTIONS: Array<{
		value: ThemeMode;
		label: () => string;
		icon: 'sun' | 'moon' | 'monitor';
	}> = [
		{ value: 'light', label: message('page.settings.themeLight'), icon: 'sun' },
		{ value: 'dark', label: message('page.settings.themeDark'), icon: 'moon' },
		{ value: 'system', label: message('page.settings.themeSystem'), icon: 'monitor' },
	];

	const PRESET_OPTIONS = [
		{ value: 'default', label: message('page.settings.presetDefault') },
		{ value: 'paper', label: message('page.settings.presetPaper') },
		{ value: 'slate', label: message('page.settings.presetSlate') },
		{ value: 'warm', label: message('page.settings.presetWarm') },
	];

	const presetOptions = $derived([
		...PRESET_OPTIONS,
		...(preferences.customTheme
			? [{ value: 'custom', label: preferences.customTheme.name || 'Custom' }]
			: []),
	]);

	const ACCENT_OPTIONS: Array<{ value: AccentColor; label: () => string; swatch: string }> = [
		{
			value: 'orange',
			label: message('page.settings.accentOrange'),
			swatch: 'hsl(24 88% 40%)',
		},
		{
			value: 'blue',
			label: message('page.settings.accentBlue'),
			swatch: 'hsl(217 91% 40%)',
		},
		{
			value: 'violet',
			label: message('page.settings.accentViolet'),
			swatch: 'hsl(262 83% 45%)',
		},
		{
			value: 'green',
			label: message('page.settings.accentGreen'),
			swatch: 'hsl(152 65% 30%)',
		},
	];

	const FONT_SIZE_OPTIONS = [
		{ value: 'small', label: message('page.settings.fontSizeSmall') },
		{ value: 'default', label: message('page.settings.fontSizeDefault') },
		{ value: 'large', label: message('page.settings.fontSizeLarge') },
	];

	const DENSITY_OPTIONS = [
		{ value: 'compact', label: message('page.settings.densityCompact') },
		{ value: 'default', label: message('page.settings.densityDefault') },
		{ value: 'comfortable', label: message('page.settings.densityComfortable') },
	];

	function openFullSettings(): void {
		ui.setQuickSettingsOpen(false);
		void goto(resolve('/settings'));
	}

	function openShortcuts(): void {
		ui.setQuickSettingsOpen(false);
		ui.setHelpOpen(true);
	}
</script>

<Sheet
	bind:open={ui.quickSettingsOpen}
	title={t('layout.quickSettings.title')}
	width="22rem"
	onclose={() => ui.setQuickSettingsOpen(false)}
>
	<div class="space-y-5">
		<section>
			<h3 class="text-caption font-medium text-foreground">{t('page.settings.theme')}</h3>
			<div class="mt-2 flex flex-wrap gap-2">
				{#each THEME_OPTIONS as option (option.value)}
					<Button
						variant={preferences.theme === option.value ? 'secondary' : 'outline'}
						size="sm"
						onclick={() => preferences.setTheme(option.value)}
					>
						<Icon name={option.icon} size="sm" />
						{option.label()}
					</Button>
				{/each}
			</div>
		</section>

		<section>
			<label class="text-caption font-medium text-foreground" for="quick-theme-preset">
				{t('page.settings.themePreset')}
			</label>
			<Select
				id="quick-theme-preset"
				value={preferences.themePreset}
				options={presetOptions}
				placeholder={t('page.settings.themePreset')}
				class="mt-2 w-full"
				onchange={(value) => preferences.setThemePreset(value as ThemePreset)}
			/>
		</section>

		<section>
			<h3 class="text-caption font-medium text-foreground">{t('page.settings.accent')}</h3>
			<div class="mt-2 flex items-center gap-2">
				{#each ACCENT_OPTIONS as option (option.value)}
					<button
						type="button"
						aria-label={option.label()}
						aria-pressed={preferences.accent === option.value}
						title={option.label()}
						class="h-7 w-7 rounded-full border-2 transition-transform hover:scale-105 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
						class:border-foreground={preferences.accent === option.value}
						class:border-transparent={preferences.accent !== option.value}
						style:background-color={option.swatch}
						onclick={() => preferences.setAccent(option.value)}
					></button>
				{/each}
			</div>
		</section>

		<section class="grid grid-cols-2 gap-3">
			<div>
				<label class="text-caption font-medium text-foreground" for="quick-font-size">
					{t('page.settings.interfaceFontSize')}
				</label>
				<Select
					id="quick-font-size"
					value={preferences.fontSize}
					options={FONT_SIZE_OPTIONS}
					placeholder={t('page.settings.interfaceFontSize')}
					class="mt-2 w-full"
					onchange={(value) => preferences.setFontSize(value as FontSize)}
				/>
			</div>
			<div>
				<label class="text-caption font-medium text-foreground" for="quick-density">
					{t('page.settings.interfaceDensity')}
				</label>
				<Select
					id="quick-density"
					value={preferences.density}
					options={DENSITY_OPTIONS}
					placeholder={t('page.settings.interfaceDensity')}
					class="mt-2 w-full"
					onchange={(value) => preferences.setDensity(value as Density)}
				/>
			</div>
		</section>

		<div class="flex flex-wrap gap-2 border-t border-border pt-3">
			<Button variant="outline" size="sm" onclick={openFullSettings}>
				<Icon name="sliders" size="sm" />
				{t('layout.quickSettings.fullSettings')}
			</Button>
			<Button variant="ghost" size="sm" onclick={openShortcuts}>
				<Icon name="command" size="sm" />
				{t('layout.quickSettings.shortcuts')}
			</Button>
		</div>
	</div>
</Sheet>
