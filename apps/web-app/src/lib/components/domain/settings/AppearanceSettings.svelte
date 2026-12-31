<script lang="ts">
	import Card from '#lib/ui/components/Card.svelte';
	import Switch from '#lib/ui/components/Switch.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Slider from '#lib/ui/components/Slider.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import {
		preferences,
		EDITOR_FONT_SIZE_MIN,
		EDITOR_FONT_SIZE_MAX,
		type AccentColor,
		type Density,
		type FontSize,
		type ThemeMode,
		type ThemePreset,
	} from '#lib/stores/preferences.svelte';
	import { parseCustomTheme } from '#lib/theme/custom-theme';
	import {
		describeToolOutputBudgets,
		resolveToolOutputBudgets,
		type ToolOutputDetail,
	} from '#lib/config/tool-output';
	import { toasts } from '#lib/stores/toast.svelte';
	import { t, message } from '#lib/i18n';

	const THEME_OPTIONS = [
		{ value: 'light', label: message('page.settings.themeLight') },
		{ value: 'dark', label: message('page.settings.themeDark') },
		{ value: 'system', label: message('page.settings.themeSystem') },
	];

	const PRESET_OPTIONS = [
		{ value: 'default', label: message('page.settings.presetDefault') },
		{ value: 'paper', label: message('page.settings.presetPaper') },
		{ value: 'slate', label: message('page.settings.presetSlate') },
		{ value: 'warm', label: message('page.settings.presetWarm') },
	];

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

	const DENSITY_OPTIONS = [
		{ value: 'compact', label: message('page.settings.densityCompact') },
		{ value: 'default', label: message('page.settings.densityDefault') },
		{
			value: 'comfortable',
			label: message('page.settings.densityComfortable'),
		},
	];

	const FONT_SIZE_OPTIONS = [
		{ value: 'small', label: message('page.settings.fontSizeSmall') },
		{ value: 'default', label: message('page.settings.fontSizeDefault') },
		{ value: 'large', label: message('page.settings.fontSizeLarge') },
	];

	const TOOL_DETAIL_OPTIONS = [
		{ value: 'compact', label: message('page.settings.detailCompact') },
		{ value: 'balanced', label: message('page.settings.detailBalanced') },
		{ value: 'verbose', label: message('page.settings.detailVerbose') },
	];

	const toolBudgetsHint = $derived(
		describeToolOutputBudgets(resolveToolOutputBudgets(preferences.toolOutputDetail)),
	);

	let themeFileInput = $state<HTMLInputElement | null>(null);

	const PRESET_SELECT_OPTIONS = $derived([
		...PRESET_OPTIONS,
		...(preferences.customTheme
			? [{ value: 'custom', label: preferences.customTheme.name || 'Custom' }]
			: []),
	]);

	function importThemeFile(event: Event): void {
		const input = event.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		if (!file) return;
		const reader = new FileReader();
		reader.onload = () => {
			const result = parseCustomTheme(String(reader.result ?? ''));
			if (!result.theme) {
				toasts.error(t('page.settings.importThemeFailed'), result.error);
				return;
			}
			preferences.setCustomTheme(result.theme);
			toasts.success(t('page.settings.importThemeApplied'), result.theme.name);
			input.value = '';
		};
		reader.readAsText(file);
	}

	function clearCustomTheme(): void {
		preferences.setCustomTheme(null);
	}
</script>

<div class="space-y-3">
	<Card title={t('page.settings.theme')} description={t('page.settings.themeDesc')}>
		<div class="flex flex-wrap gap-2">
			{#each THEME_OPTIONS as option (option.value)}
				<Button
					variant={preferences.theme === option.value ? 'secondary' : 'outline'}
					size="sm"
					onclick={() => preferences.setTheme(option.value as ThemeMode)}
				>
					<Icon
						name={option.value === 'light' ? 'sun' : option.value === 'dark' ? 'moon' : 'monitor'}
						size="sm"
					/>
					{option.label()}
				</Button>
			{/each}
		</div>
	</Card>

	<Card title={t('page.settings.themePreset')} description={t('page.settings.themePresetDesc')}>
		<div class="flex flex-wrap items-center gap-4">
			<Select
				value={preferences.themePreset}
				options={PRESET_SELECT_OPTIONS}
				placeholder={t('page.settings.themePreset')}
				class="w-56"
				onchange={(value) => preferences.setThemePreset(value as ThemePreset)}
			/>
			<div class="flex items-center gap-2" role="group" aria-label={t('page.settings.accent')}>
				{#each ACCENT_OPTIONS as option (option.value)}
					<button
						type="button"
						aria-label={option.label()}
						aria-pressed={preferences.accent === option.value}
						title={option.label()}
						class="h-6 w-6 rounded-full border-2 transition-transform hover:scale-105 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
						class:border-foreground={preferences.accent === option.value}
						class:border-transparent={preferences.accent !== option.value}
						style:background-color={option.swatch}
						onclick={() => preferences.setAccent(option.value)}
					></button>
				{/each}
			</div>
		</div>

		<div class="mt-3 border-t border-border pt-3">
			<div class="flex flex-wrap items-center gap-2">
				<input
					bind:this={themeFileInput}
					type="file"
					accept="application/json,.json"
					class="sr-only"
					onchange={importThemeFile}
				/>
				<Button variant="outline" size="sm" onclick={() => themeFileInput?.click()}>
					<Icon name="file" size="sm" />
					{t('page.settings.importTheme')}
				</Button>
				{#if preferences.customTheme}
					<span class="text-micro text-muted-foreground">
						{t('page.settings.customThemeActive')} · {preferences.customTheme.name}
					</span>
					<Button variant="ghost" size="sm" onclick={clearCustomTheme}>
						{t('page.settings.clearTheme')}
					</Button>
				{/if}
			</div>
			<p class="mt-2 text-caption text-muted-foreground">
				{t('page.settings.importThemeDesc')}
			</p>
		</div>
	</Card>

	<Card
		title={t('page.settings.interfaceFontSize')}
		description={t('page.settings.interfaceFontSizeDesc')}
	>
		<Select
			value={preferences.fontSize}
			options={FONT_SIZE_OPTIONS}
			placeholder={t('page.settings.interfaceFontSize')}
			class="w-56"
			onchange={(value) => preferences.setFontSize(value as FontSize)}
		/>
	</Card>

	<Card
		title={t('page.settings.interfaceDensity')}
		description={t('page.settings.interfaceDensityDesc')}
	>
		<Select
			value={preferences.density}
			options={DENSITY_OPTIONS}
			placeholder={t('page.settings.density')}
			class="w-56"
			onchange={(value) => preferences.setDensity(value as Density)}
		/>
	</Card>

	<Card title={t('page.settings.toolOutput')} description={t('page.settings.toolOutputDesc')}>
		<Switch
			checked={preferences.toolOutputPreviews}
			label={t('page.settings.summarizeToolOutputs')}
			onchange={() => preferences.setToolOutputPreviews(!preferences.toolOutputPreviews)}
		/>
		<div class="mt-3">
			<Select
				value={preferences.toolOutputDetail}
				options={TOOL_DETAIL_OPTIONS}
				placeholder={t('page.settings.detail')}
				class="w-56"
				disabled={!preferences.toolOutputPreviews}
				onchange={(value) => preferences.setToolOutputDetail(value as ToolOutputDetail)}
			/>
			<p class="mt-2 text-caption text-muted-foreground">
				{t('page.settings.previewBudgets', { hint: toolBudgetsHint })}
			</p>
		</div>
		<div class="mt-3 border-t border-border/60 pt-3">
			<Switch
				checked={preferences.reasoningVisible}
				label={t('page.settings.showReasoning')}
				onchange={() => preferences.setReasoningVisible(!preferences.reasoningVisible)}
			/>
			<p class="mt-2 text-caption text-muted-foreground">
				{t('page.settings.showReasoningDesc')}
			</p>
		</div>
	</Card>

	<Card title={t('page.settings.editor')} description={t('page.settings.editorDesc')}>
		<div class="flex items-center gap-3">
			<Slider
				min={EDITOR_FONT_SIZE_MIN}
				max={EDITOR_FONT_SIZE_MAX}
				step="1"
				value={preferences.editorFontSize}
				oninput={(value) => preferences.setEditorFontSize(value)}
				class="flex-1"
			/>
			<span class="w-16 shrink-0 text-right text-caption tabular-nums text-muted-foreground">
				{t('common.pixelValue', { value: preferences.editorFontSize })}
			</span>
		</div>
		<Switch
			checked={preferences.editorWordWrap}
			label={t('page.settings.editorWordWrap')}
			class="mt-3"
			onchange={() => preferences.setEditorWordWrap(!preferences.editorWordWrap)}
		/>
		<div class="mt-3 border-t border-border/60 pt-3">
			<Switch
				checked={preferences.editorFormatOnSave}
				label={t('page.settings.editorFormatOnSave')}
				onchange={() => preferences.setEditorFormatOnSave(!preferences.editorFormatOnSave)}
			/>
			<p class="mt-2 text-caption text-muted-foreground">
				{t('page.settings.editorFormatOnSaveDesc')}
			</p>
		</div>
		<div class="mt-3 border-t border-border/60 pt-3">
			<Switch
				checked={preferences.editorCodeActionsOnSave}
				label={t('page.settings.editorCodeActionsOnSave')}
				onchange={() =>
					preferences.setEditorCodeActionsOnSave(!preferences.editorCodeActionsOnSave)}
			/>
			<p class="mt-2 text-caption text-muted-foreground">
				{t('page.settings.editorCodeActionsOnSaveDesc')}
			</p>
		</div>
	</Card>
</div>
