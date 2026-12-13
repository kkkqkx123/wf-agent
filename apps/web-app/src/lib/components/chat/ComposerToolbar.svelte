<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import ModelPicker from '#lib/components/chat/ModelPicker.svelte';
	import AgentPicker from '#lib/components/chat/AgentPicker.svelte';
	import WorkflowPicker from '#lib/components/chat/WorkflowPicker.svelte';
	import ExecutionTypePicker, {
		type ExecutionType,
	} from '#lib/components/chat/ExecutionTypePicker.svelte';
	import type { IconName } from '#lib/ui/icons/paths';
	import type { MessageKey } from '#lib/i18n';
	import { t } from '#lib/i18n';
	import type { ImageDetail } from '#lib/types/models';

	const EXECUTION_ICONS: Record<ExecutionType, IconName> = {
		agent: 'cpu',
		workflow: 'workflow',
		chat: 'sparkles',
		tree: 'git-branch',
	};

	const EXECUTION_LABELS: Record<ExecutionType, MessageKey> = {
		agent: 'chat.executionTypePicker.labelAgent',
		workflow: 'chat.executionTypePicker.labelWorkflow',
		chat: 'chat.executionTypePicker.labelChat',
		tree: 'chat.executionTypePicker.labelTree',
	};

	const IMAGE_DETAIL_OPTIONS = [
		{ value: '', label: t('chat.composer.imageDetailDefault') },
		{ value: 'auto', label: t('chat.composer.imageDetailAuto') },
		{ value: 'low', label: t('chat.composer.imageDetailLow') },
		{ value: 'high', label: t('chat.composer.imageDetailHigh') },
		{ value: 'original', label: t('chat.composer.imageDetailOriginal') },
	];

	interface Props {
		model: string;
		agent: string;
		workflow: string;
		executionType: ExecutionType;
		/** An opened session keeps its executor; only new drafts can switch. */
		lockExecutionType?: boolean;
		imageDetail: ImageDetail | null;
		fullscreen?: boolean;
		/** Key of the open picker, so only one dropdown is expanded at a time. */
		activePicker?: string | null;
		onpick?: (key: string | null) => void;
		onfiles?: (files: FileList) => void;
		onimageDetail?: (detail: ImageDetail | null) => void;
		onresetHeight?: () => void;
		ontogglefullscreen?: () => void;
	}

	let {
		model = $bindable(),
		agent = $bindable(),
		workflow = $bindable(),
		executionType = $bindable(),
		lockExecutionType = false,
		imageDetail,
		fullscreen = false,
		activePicker = null,
		onpick,
		onfiles,
		onimageDetail,
		onresetHeight,
		ontogglefullscreen,
	}: Props = $props();

	let attachInput = $state<HTMLInputElement | null>(null);
	let imageInput = $state<HTMLInputElement | null>(null);

	function handleInput(event: Event): void {
		const input = event.target as HTMLInputElement | null;
		if (input?.files && input.files.length > 0) onfiles?.(input.files);
		if (input) input.value = '';
	}
</script>

<div
	class="flex flex-wrap items-center gap-2"
	role="toolbar"
	aria-label={t('chat.composer.ariaLabel')}
>
	{#if lockExecutionType}
		<span
			class="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-md border border-border bg-card px-2.5 text-caption font-medium text-foreground"
		>
			<Icon name={EXECUTION_ICONS[executionType]} class="size-4" />
			{t(EXECUTION_LABELS[executionType])}
		</span>
	{:else}
		<ExecutionTypePicker
			bind:value={executionType}
			class="shrink-0"
			{activePicker}
			pickerKey="execution"
			onActivate={(key) => onpick?.(key)}
			onClose={() => onpick?.(null)}
		/>
	{/if}
	{#if executionType === 'agent'}
		<AgentPicker
			bind:value={agent}
			class="shrink-0"
			{activePicker}
			pickerKey="agent"
			onActivate={(key) => onpick?.(key)}
			onClose={() => onpick?.(null)}
		/>
	{:else if executionType === 'workflow'}
		<WorkflowPicker
			bind:value={workflow}
			class="shrink-0"
			{activePicker}
			pickerKey="workflow"
			onActivate={(key) => onpick?.(key)}
			onClose={() => onpick?.(null)}
		/>
	{/if}
	<ModelPicker
		bind:value={model}
		class="shrink-0"
		{activePicker}
		pickerKey="model"
		onActivate={(key) => onpick?.(key)}
		onClose={() => onpick?.(null)}
	/>
	<IconButton
		icon="file"
		label={t('chat.composer.attachFiles')}
		onclick={() => attachInput?.click()}
		compact
		disabled={executionType === 'tree'}
	/>
	<IconButton
		icon="image"
		label={t('chat.composer.attachImages')}
		onclick={() => imageInput?.click()}
		compact
		disabled={executionType === 'workflow'}
	/>
	<Select
		size="sm"
		aria-label={t('chat.composer.imageDetail')}
		value={imageDetail ?? ''}
		options={IMAGE_DETAIL_OPTIONS}
		placeholder=""
		disabled={executionType === 'workflow'}
		title={t('chat.composer.imageDetailTitle')}
		class="w-32 shrink-0"
		onchange={(value) => onimageDetail?.((value || null) as ImageDetail | null)}
	/>
	<input bind:this={attachInput} type="file" multiple class="hidden" onchange={handleInput} />
	<input
		bind:this={imageInput}
		type="file"
		multiple
		accept="image/png,image/jpeg,image/gif,image/webp"
		class="hidden"
		onchange={handleInput}
	/>
	<span class="min-w-2 flex-1"></span>
	{#if onresetHeight}
		<IconButton
			icon="undo"
			label={t('chat.composer.resetHeight')}
			onclick={() => onresetHeight?.()}
			compact
		/>
	{/if}
	{#if ontogglefullscreen}
		<IconButton
			icon={fullscreen ? 'minimize' : 'maximize'}
			label={fullscreen ? t('chat.composer.collapseComposer') : t('chat.composer.expandComposer')}
			onclick={() => ontogglefullscreen?.()}
			compact
			active={fullscreen}
		/>
	{/if}
</div>
