<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import PageHeader from '#lib/components/layout/PageHeader.svelte';
	import { sessions } from '#lib/stores/sessions.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import { copyPlainText } from '#lib/utils/clipboard';
	import { transcriptCopyText } from '#lib/chat/transcript-copy';
	import { appPath } from '#lib/utils/route';
	import type { SessionExecutorType } from '#lib/types/models';
	import { t, type MessageKey } from '#lib/i18n';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';

	/** Message key for how each executor is named in the header. */
	const EXECUTION_KEYS: Record<SessionExecutorType, MessageKey> = {
		agent: 'chat.executionTypePicker.labelAgent',
		chat: 'chat.executionTypePicker.labelChat',
		workflow: 'chat.executionTypePicker.labelWorkflow',
	};

	/** Header label for an executor; unknown kinds fall back to the raw value. */
	function executionLabel(type: SessionExecutorType): string {
		return EXECUTION_KEYS[type] ? t(EXECUTION_KEYS[type]) : type;
	}

	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const session = $derived(controller.session);
	const selectedId = $derived(controller.selectedId);
	const title = $derived(
		session ? sessions.label(session.id) : t('chat.chatSessionHeader.newSession'),
	);
	const kindLabel = $derived(
		controller.viewKind === 'tree' ? 'Tree' : executionLabel(controller.sessionExecutor),
	);
	const canCopyTranscript = $derived(controller.transcriptView.messages.length > 0);
	let copied = $state(false);
	let copyTimer: ReturnType<typeof setTimeout> | null = null;

	async function copyTranscript(): Promise<void> {
		// Serialized from the stored messages, so windowed rendering cannot
		// truncate the copied history.
		if (!(await copyPlainText(transcriptCopyText(controller.transcriptView.messages)))) {
			toasts.error(t('common.copyFailed'));
			return;
		}
		copied = true;
		if (copyTimer) clearTimeout(copyTimer);
		copyTimer = setTimeout(() => (copied = false), 1200);
	}
</script>

<PageHeader
	density="bar"
	{title}
	refreshing={controller.busy}
	onrefresh={() => controller.refresh()}
>
	{#snippet meta()}
		{#if session}
			<StatusBadge status={session.status} size="sm" />
			<Badge variant="outline">{kindLabel}</Badge>
			{#if session.profileId}
				<Badge variant="outline" class="font-mono">{session.profileId}</Badge>
			{/if}
		{/if}
	{/snippet}
	{#snippet actions()}
		{#if selectedId}
			{#if canCopyTranscript}
				<IconButton
					icon={copied ? 'check' : 'copy'}
					label={copied ? t('common.copied') : t('chat.chatSessionHeader.copyTranscript')}
					compact
					onclick={() => void copyTranscript()}
				/>
			{/if}
			<IconButton
				icon="git-branch"
				label={t('chat.chatSessionHeader.fork')}
				compact
				onclick={() => void controller.forkCurrent()}
			/>
			<IconButton
				icon="star"
				label={sessions.isStarred(selectedId)
					? t('chat.chatSessionHeader.unstar')
					: t('chat.chatSessionHeader.star')}
				compact
				onclick={() => void sessions.toggleStar(selectedId)}
			/>
			<Button variant="outline" size="sm" href={appPath(`/executions/${selectedId}`)}>
				<Icon name="arrow-right" size={13} />
				{t('chat.chatSessionHeader.fullDetail')}
			</Button>
		{/if}
	{/snippet}
</PageHeader>
