<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import NumberInput from '#lib/ui/components/NumberInput.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import {
		NEW_HOOK_SOURCE_INDEX,
		parseDefinitionHooks,
		withDefinitionHooks,
		type HookEntryView,
	} from '#lib/services/hook-definition';
	import {
		hookAllowsTrigger,
		hookRequiresHandler,
		hookTypesForKind,
		isGateHook,
	} from '#lib/services/hook-vocabulary';
	import type { TemplateKind } from '#lib/types/models';
	import { t } from '#lib/i18n';

	interface Props {
		kind: TemplateKind;
		definition: Record<string, unknown>;
		onchange: (next: Record<string, unknown>) => void;
	}

	let { kind, definition, onchange }: Props = $props();

	const entries = $derived(parseDefinitionHooks(kind, definition));
	const familyPoints = $derived(
		kind === 'workflow' ? hookTypesForKind('workflow') : hookTypesForKind('agent'),
	);

	function commit(next: HookEntryView[]): void {
		onchange(withDefinitionHooks(kind, definition, next));
	}

	function patch(index: number, changes: Partial<HookEntryView>): void {
		commit(entries.map((entry, i) => (i === index ? { ...entry, ...changes } : entry)));
	}

	function remove(index: number): void {
		commit(entries.filter((_, i) => i !== index));
	}

	function add(): void {
		const hookType = familyPoints.find((point) => hookAllowsTrigger(point)) ?? '';
		commit([
			...entries,
			{
				hookType,
				handler: '',
				condition: '',
				priority: 0,
				enabled: true,
				createCheckpoint: false,
				sourceIndex: NEW_HOOK_SOURCE_INDEX,
			},
		]);
	}

	function optionsFor(current: string): Array<{ value: string; label: string }> {
		const options = familyPoints.map((point) => ({ value: point, label: point }));
		if (current !== '' && !familyPoints.includes(current)) {
			options.push({ value: current, label: current });
		}
		return options;
	}

	function inputValue(event: Event): string {
		return (event.currentTarget as HTMLInputElement).value;
	}
</script>

<div class="mt-4 space-y-3 border-t border-border pt-3">
	<div class="flex items-center justify-between gap-2">
		<p class="text-caption font-medium text-foreground">{t('domain.hooksForm.title')}</p>
		<Button variant="outline" size="sm" onclick={add}>
			<Icon name="plus" size="sm" />
			{t('domain.hooksForm.add')}
		</Button>
	</div>
	<p class="text-micro text-muted-foreground">{t('domain.hooksForm.note')}</p>
	{#each entries as entry, index (index)}
		<div class="space-y-2 border-t border-border pt-2">
			<div class="flex items-center justify-between gap-2">
				<span class="text-caption text-muted-foreground">
					{t('domain.hooksForm.entry', { index: index + 1 })}
				</span>
				<Button
					variant="ghost"
					size="sm"
					title={t('domain.hooksForm.remove')}
					onclick={() => remove(index)}
				>
					<Icon name="trash" size="sm" />
				</Button>
			</div>
			<Select
				size="sm"
				label={t('domain.hooksForm.hookType')}
				value={entry.hookType}
				options={optionsFor(entry.hookType)}
				placeholder={t('domain.hooksForm.hookTypePlaceholder')}
				onchange={(hookType) => patch(index, { hookType })}
			/>
			<Input
				size="sm"
				label={t('domain.hooksForm.handler')}
				value={entry.handler}
				placeholder={t('domain.hooksForm.handlerPlaceholder')}
				oninput={(event) => patch(index, { handler: inputValue(event) })}
			/>
			{#if !hookAllowsTrigger(entry.hookType) && entry.handler === ''}
				<p class="text-micro text-warning">{t('domain.hooksForm.closedWithoutHandler')}</p>
			{:else if hookRequiresHandler(entry.hookType) && entry.handler === ''}
				<p class="text-micro text-warning">{t('domain.hooksForm.needsHandler')}</p>
			{/if}
			{#if isGateHook(entry.hookType)}
				<p class="text-micro text-muted-foreground">{t('domain.hooksForm.gateNote')}</p>
			{/if}
			<div class="grid grid-cols-2 gap-2">
				<NumberInput
					size="sm"
					label={t('domain.hooksForm.priority')}
					value={entry.priority}
					min={0}
					onchange={(priority) => patch(index, { priority })}
				/>
				<div class="flex items-end gap-3 pb-1">
					<Checkbox
						label={t('domain.hooksForm.enabled')}
						checked={entry.enabled}
						onchange={(enabled) => patch(index, { enabled })}
					/>
				</div>
			</div>
			<Input
				size="sm"
				label={t('domain.hooksForm.condition')}
				value={entry.condition}
				oninput={(event) => patch(index, { condition: inputValue(event) })}
			/>
			<Checkbox
				label={t('domain.hooksForm.createCheckpoint')}
				checked={entry.createCheckpoint}
				onchange={(createCheckpoint) => patch(index, { createCheckpoint })}
			/>
		</div>
	{/each}
</div>
