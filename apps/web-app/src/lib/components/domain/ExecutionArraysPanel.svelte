<script lang="ts">
	import MessageBubble from '#lib/components/domain/MessageBubble.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import LoopAnchorStrip from '#lib/components/domain/LoopAnchorStrip.svelte';
	import LoopMessageAnchor from '#lib/components/domain/LoopMessageAnchor.svelte';
	import { LoopAnchorStore } from '#lib/domain/loop-anchors.svelte';
	import {
		createExecutionAnchor,
		deleteExecutionAnchor,
		getExecutionArrayMessages,
		listExecutionAnchors,
		listExecutionArrays,
		type ExecutionArraySummary,
	} from '#lib/services/executions';
	import type { LoopMessage } from '#lib/types/models';
	import { t } from '#lib/i18n';

	/** Foldable message arrays of one workflow execution; owns its loading. */
	let { id }: { id: string } = $props();

	let arrays = $state<ExecutionArraySummary[]>([]);
	let selected = $state<string | null>(null);
	let messages = $state<LoopMessage[]>([]);
	let error = $state<string | null>(null);
	let loading = $state(false);
	let anchorStore = $state<LoopAnchorStore | null>(null);
	let seen = $state('');

	$effect(() => {
		const executionId = id;
		if (seen === executionId) return;
		seen = executionId;
		void load(executionId);
	});

	$effect(() => {
		const executionId = id;
		const contextId = selected;
		if (!executionId || !contextId) return;
		const store = new LoopAnchorStore({
			load: () => listExecutionAnchors(executionId),
			create: (input) => createExecutionAnchor(executionId, { ...input, contextId }),
			remove: (anchorId) => deleteExecutionAnchor(executionId, anchorId),
		});
		anchorStore = store;
		void store.refresh();
		void loadMessages(executionId, contextId);
	});

	async function load(executionId: string): Promise<void> {
		error = null;
		loading = true;
		try {
			arrays = await listExecutionArrays(executionId);
			selected = arrays[0]?.context_id ?? null;
		} catch (e) {
			seen = '';
			arrays = [];
			selected = null;
			error = e instanceof Error ? e.message : t('domain.executionArrays.emptyTitle');
		} finally {
			loading = false;
		}
	}

	async function loadMessages(executionId: string, contextId: string): Promise<void> {
		try {
			messages = await getExecutionArrayMessages(executionId, contextId);
		} catch (e) {
			messages = [];
			error = e instanceof Error ? e.message : t('domain.executionArrays.emptyTitle');
		}
	}
</script>

<PageState
	{loading}
	{error}
	errorTitle={t('domain.executionArrays.emptyTitle')}
	empty={arrays.length === 0}
	emptyTitle={t('domain.executionArrays.emptyTitle')}
	emptyDescription={t('domain.executionArrays.emptyDescription')}
	onretry={() => void load(id)}
	class="rounded-lg border border-border bg-card"
>
	<div class="mx-auto flex max-w-3xl flex-col gap-3">
		<label class="flex items-center gap-2 text-caption text-muted-foreground">
			{t('domain.executionArrays.selectArray')}
			<Select
				value={selected ?? ''}
				onchange={(value) => {
					selected = typeof value === 'string' && value ? value : null;
				}}
				options={arrays.map((array) => ({
					value: array.context_id,
					label: `${array.context_id} (${array.message_count}${t('domain.executionArrays.messages')}, ${array.anchor_count}${t('domain.executionArrays.anchors')})`,
				}))}
			/>
		</label>
		{#if anchorStore}
			<LoopAnchorStrip store={anchorStore} />
		{/if}
		{#each messages as message (message.id)}
			<MessageBubble {message} />
			{#if anchorStore}
				<LoopMessageAnchor store={anchorStore} messageId={message.id} />
			{/if}
		{/each}
	</div>
</PageState>
