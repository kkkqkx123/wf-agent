<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import ComposerQueue from '#lib/components/chat/ComposerQueue.svelte';
	import ComposerAttachments from '#lib/components/chat/ComposerAttachments.svelte';
	import ComposerPastedParts from '#lib/components/chat/ComposerPastedParts.svelte';
	import ComposerMentionPicker from '#lib/components/chat/ComposerMentionPicker.svelte';
	import ComposerToolbar from '#lib/components/chat/ComposerToolbar.svelte';
	import ComposerEditor from '#lib/components/chat/ComposerEditor.svelte';
	import StarterRow from '#lib/components/chat/StarterRow.svelte';
	import type { ExecutionType } from '#lib/components/chat/ExecutionTypePicker.svelte';
	import {
		commandLabel,
		matchCommands,
		parseCommand,
		type CommandAction,
	} from '#lib/config/commands';
	import type { MentionCandidate } from '#lib/services/mentions';
	import { ComposerDraft } from '#lib/chat/composer-draft.svelte';
	import { FILE_KIND, MENTION_KINDS, MentionSearch } from '#lib/chat/mention-search.svelte';
	import { entityMention } from '#lib/utils/mentions';
	import { cn } from '#lib/ui/cn';
	import type { OutgoingMessage } from '#lib/types/models';
	import type { StarterSuggestion } from '#lib/services/starters';
	import { t } from '#lib/i18n';

	interface Props {
		model?: string;
		agent?: string;
		workflow?: string;
		executionType?: ExecutionType;
		/** An opened session keeps its executor; only new drafts can switch. */
		lockExecutionType?: boolean;
		busy?: boolean;
		draftKey?: string;
		suggestions?: StarterSuggestion[];
		showSuggestions?: boolean;
		fullscreen?: boolean;
		/** Fixed-height card (resized via the drag handle): the input stretches. */
		grow?: boolean;
		onToggleFullscreen?: () => void;
		onResetHeight?: () => void;
		onsend?: (message: OutgoingMessage) => boolean;
		onstop?: () => void;
		oncommand?: (action: CommandAction, arg: string) => void;
		onSuggestionSelect?: (suggestion: StarterSuggestion) => void;
		/** Files dropped anywhere on the chat area, consumed once. */
		externalDrop?: File[] | null;
		onexternalDropConsumed?: () => void;
	}

	let {
		model = $bindable(''),
		agent = $bindable(''),
		workflow = $bindable(''),
		executionType = $bindable('agent'),
		lockExecutionType = false,
		busy = false,
		draftKey = 'new',
		suggestions = [],
		showSuggestions = false,
		fullscreen = false,
		grow = false,
		onToggleFullscreen,
		onResetHeight,
		onsend,
		onstop,
		oncommand,
		onSuggestionSelect,
		externalDrop = null,
		onexternalDropConsumed,
	}: Props = $props();

	const draft = new ComposerDraft();
	const search = new MentionSearch();

	let box = $state<HTMLTextAreaElement | null>(null);
	let activePicker = $state<string | null>(null);
	let mentionDismissed = $state(false);
	let handledKey = $state('');
	let commandIndex = $state(0);
	let commandDismissed = $state(false);
	let commandList = $state<HTMLDivElement | null>(null);

	const imagesBlocked = $derived(executionType === 'workflow');

	$effect(() => {
		const files = externalDrop;
		if (!files || files.length === 0) return;
		void draft.addFiles(files, imagesBlocked);
		onexternalDropConsumed?.();
	});

	onMount(() => {
		void draft.loadLimits();
	});

	// The draft key follows the active session; each key keeps its own text.
	// The switch is untracked so persisting on the way out cannot re-trigger it.
	$effect(() => {
		const key = draftKey;
		untrack(() => draft.attach(key));
	});

	// A fresh draft key starts with a clean mention popup.
	$effect(() => {
		if (draftKey === handledKey) return;
		handledKey = draftKey;
		mentionDismissed = false;
		search.hide();
	});

	/** The `@…` fragment the caret sits behind, split into kind and term. */
	const mention = $derived.by(() => {
		const cursor = box?.selectionStart ?? draft.draft.length;
		const match = /(?:^|[^A-Za-z0-9_\\])@([\w./:-]*)$/.exec(draft.draft.slice(0, cursor));
		if (!match) return null;
		const separator = match[1].indexOf(':');
		if (separator < 0) return { kind: '', term: match[1] };
		return {
			kind: match[1].slice(0, separator),
			term: match[1].slice(separator + 1),
		};
	});

	const mentionVisible = $derived(mention !== null && !mentionDismissed);

	/** A typed kind narrows the search to that entity kind. */
	const mentionTypes = $derived(
		mention?.kind ? MENTION_KINDS.filter((kind) => kind === mention.kind) : MENTION_KINDS,
	);

	/** Category chips help before a term exists; they never stand in for hits.
	 * File references are not searchable, so they get their own chip. */
	const kindHints = $derived(
		mention && mention.term === '' && mention.kind === '' ? [...MENTION_KINDS, FILE_KIND] : [],
	);

	const commandHints = $derived(
		draft.draft.startsWith('/') ? matchCommands(draft.draft.slice(1).split(/\s+/)[0]) : [],
	);

	/** The slash picker hides on Escape and returns on the next keystroke. */
	const commandVisible = $derived(commandHints.length > 0 && !commandDismissed);

	// Candidates come from the shared search channel, so the newest query wins.
	$effect(() => {
		if (!mention) {
			search.hide();
			return;
		}
		search.update(mention.term, mentionTypes, mention.kind === FILE_KIND);
	});

	function focusEditor(): void {
		box?.focus();
	}

	function placeCaret(offset: number): void {
		box?.focus();
		box?.setSelectionRange(offset, offset);
	}

	function dismissMentions(): void {
		mentionDismissed = true;
		search.hide();
	}

	function pickMention(hit: MentionCandidate): void {
		const reference = hit.kind === FILE_KIND ? `@file:${hit.id}` : entityMention(hit.kind, hit.id);
		const separator = hit.kind === FILE_KIND ? '' : ' ';
		placeCaret(
			draft.insertReference(reference, box?.selectionStart ?? draft.draft.length, separator),
		);
		dismissMentions();
	}

	function insertKind(kind: string): void {
		placeCaret(draft.insertReference(`@${kind}:`, box?.selectionStart ?? draft.draft.length));
	}

	// A fresh hint list restarts the keyboard cursor at the first match.
	$effect(() => {
		void commandHints.length;
		commandIndex = 0;
	});

	function scrollCommandIntoView(): void {
		requestAnimationFrame(() => {
			commandList?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
		});
	}

	function moveCommand(delta: number): void {
		const count = commandHints.length;
		if (count === 0) return;
		commandIndex = (commandIndex + delta + count) % count;
		scrollCommandIntoView();
	}

	/**
	 * Run the active hint. A fully typed command submits with the user's
	 * argument; a partial prefix completes first — argument-less commands
	 * run right away, argument commands wait for the argument.
	 */
	function runActiveCommand(): void {
		const command = commandHints[commandIndex] ?? commandHints[0];
		if (!command) return;
		const parsed = parseCommand(draft.draft.trim());
		if (parsed && parsed.command.name === command.name) {
			onSubmit();
			return;
		}
		if (!command.arg) {
			draft.draft = `/${command.name}`;
			onSubmit();
			return;
		}
		draft.draft = `/${command.name} `;
		focusEditor();
	}

	function dismissCommands(): void {
		commandDismissed = true;
	}

	/**
	 * Capture-phase guard: the editor textarea owns Enter/Escape/arrow
	 * handling, so the slash picker claims those keys before they reach it.
	 * Only keys from the textarea are claimed; toolbar and queue rows keep
	 * their own keyboard semantics, and an open mention picker wins.
	 */
	function onCommandKeydown(event: KeyboardEvent): void {
		if (!commandVisible || mentionVisible) return;
		if (event.target !== box) return;
		switch (event.key) {
			case 'ArrowDown':
				event.preventDefault();
				event.stopPropagation();
				moveCommand(1);
				return;
			case 'ArrowUp':
				event.preventDefault();
				event.stopPropagation();
				moveCommand(-1);
				return;
			case 'Enter':
			case 'Tab':
				event.preventDefault();
				event.stopPropagation();
				runActiveCommand();
				return;
			case 'Escape':
				event.preventDefault();
				event.stopPropagation();
				dismissCommands();
				return;
		}
	}

	function submit(message: OutgoingMessage, current: boolean): void {
		if (!onsend?.(message)) return;
		draft.recordHistory(message.text);
		// A queued message leaving the editor must not clear what the user typed
		// while it waited.
		if (!current) return;
		draft.clearEditor();
		focusEditor();
	}

	function sendNext(): void {
		const next = draft.queue[0];
		if (next === undefined) return;
		if (!onsend?.(next)) return;
		draft.shiftQueue();
	}

	function onSubmit(): void {
		const expandedDraft = draft.expandPastedText(draft.draft);
		const text = expandedDraft.trim();
		if (!draft.hasContent) {
			if (draft.queue.length > 0 && !busy) sendNext();
			return;
		}
		const parsed = parseCommand(text);
		if (parsed) {
			draft.recordHistory(expandedDraft);
			draft.clearEditor();
			oncommand?.(parsed.command.action, parsed.arg);
			return;
		}
		const message: OutgoingMessage = {
			text: expandedDraft,
			attachments: draft.attachments,
			images: draft.images,
		};
		if (busy) {
			draft.recordHistory(expandedDraft);
			draft.enqueue(message);
			draft.clearEditor();
			return;
		}
		submit(message, true);
	}

	// A message waiting in the attached session's queue leaves as soon as that
	// session's turn ends. The queue follows the draft key, so switching
	// sessions can never send another session's queued turns.
	$effect(() => {
		if (!busy && draft.queue.length > 0) sendNext();
	});

	function onGlobalKeydown(event: KeyboardEvent): void {
		if (!(event.ctrlKey || event.metaKey) || !event.shiftKey) return;
		const key = event.key.toLowerCase();
		const picker = key === 'a' ? 'agent' : key === 'e' ? 'execution' : key === 'm' ? 'model' : null;
		if (!picker) return;
		event.preventDefault();
		activePicker = picker;
		focusEditor();
	}

	function closePicker(): void {
		activePicker = null;
		focusEditor();
	}

	function useSuggestion(suggestion: StarterSuggestion): void {
		draft.draft = suggestion.content;
		onSuggestionSelect?.(suggestion);
		focusEditor();
	}
</script>

<svelte:window onkeydown={onGlobalKeydown} />

<div class="flex min-h-0 flex-1 flex-col gap-2" onkeydowncapture={onCommandKeydown}>
	{#if showSuggestions && suggestions.length > 0}
		{#key draftKey}
			<StarterRow {suggestions} onSelect={useSuggestion} />
		{/key}
	{/if}

	<ComposerQueue
		queue={draft.queue}
		onmove={(index, delta) => draft.moveQueued(index, delta)}
		onedit={(index) => {
			draft.editQueued(index);
			focusEditor();
		}}
		onremove={(index) => draft.removeQueued(index)}
	/>

	{#if draft.pastedViews.length > 0}
		<ComposerPastedParts
			parts={draft.pastedViews}
			onexpand={(index) => {
				const caret = draft.expandPasted(index);
				if (caret !== null) placeCaret(caret);
			}}
			onremove={(index) => {
				const caret = draft.removePasted(index);
				if (caret !== null) placeCaret(caret);
				else focusEditor();
			}}
		/>
	{/if}

	<ComposerAttachments
		attachments={draft.attachments}
		images={draft.images}
		onremove={(index) => draft.removeAttachment(index)}
		onremoveImage={(index) => draft.removeImage(index)}
	/>

	{#if imagesBlocked && draft.images.length > 0}
		<p class="text-micro text-warning">{t('chat.composer.workflowImagesIgnored')}</p>
	{/if}
	{#if draft.stagedBudget.imageCount > 0 || draft.stagedBudget.attachmentCount > 0}
		<p class="text-micro text-muted-foreground">
			{t('chat.composer.stagedBudget', {
				images: draft.stagedBudget.imageCount,
				maxImages: draft.mediaLimits.maxImagesPerTurn,
				files: draft.stagedBudget.attachmentCount,
				maxFiles: draft.mediaLimits.attachmentMaxCount,
				kilobytes: (draft.stagedBudget.imageRemaining / 1024).toFixed(0),
			})}
		</p>
	{/if}

	{#if mentionVisible}
		<ComposerMentionPicker
			{search}
			{kindHints}
			fileKind={mention?.kind === FILE_KIND}
			kind={mention?.kind ?? ''}
			term={mention?.term ?? ''}
			onpick={pickMention}
			onkind={insertKind}
		/>
	{/if}

	{#if commandVisible}
		<div
			bind:this={commandList}
			class="mb-2 flex flex-col gap-1"
			role="listbox"
			tabindex={-1}
			aria-label={t('chat.composer.commands')}
			aria-activedescendant={`composer-command-${commandHints[commandIndex]?.name ?? ''}`}
		>
			{#each commandHints as command, index (command.name)}
				<button
					type="button"
					role="option"
					id={`composer-command-${command.name}`}
					aria-selected={index === commandIndex}
					onclick={() => {
						draft.draft = `/${command.name}${command.arg ? ' ' : ''}`;
						focusEditor();
					}}
					onmousemove={() => (commandIndex = index)}
					class={cn(
						'flex items-center gap-2 rounded-md border px-2 py-1 text-left text-caption transition-colors hover:bg-[hsl(var(--state-hover))]',
						index === commandIndex
							? 'border-border bg-[hsl(var(--state-selected))]'
							: 'border-border bg-card',
					)}
				>
					<span class="font-mono text-micro text-info">{commandLabel(command)}</span>
					<span class="min-w-0 flex-1 truncate text-muted-foreground">
						{command.description}
					</span>
				</button>
			{/each}
		</div>
	{/if}

	<ComposerToolbar
		bind:model
		bind:agent
		bind:workflow
		bind:executionType
		{lockExecutionType}
		imageDetail={draft.imageDetail}
		{fullscreen}
		{activePicker}
		onpick={(key) => (key === null ? closePicker() : (activePicker = key))}
		onfiles={(files) => void draft.addFiles(files, imagesBlocked)}
		onimageDetail={(detail) => draft.setImageDetail(detail)}
		{...onResetHeight ? { onresetHeight: onResetHeight } : {}}
		{...onToggleFullscreen ? { ontogglefullscreen: onToggleFullscreen } : {}}
	/>

	<ComposerEditor
		bind:element={box}
		{draft}
		{search}
		{mentionVisible}
		{imagesBlocked}
		{busy}
		{fullscreen}
		{grow}
		onsubmit={onSubmit}
		onstop={() => onstop?.()}
		onpick={pickMention}
		ondismissMentions={dismissMentions}
		onTyped={() => {
			mentionDismissed = false;
			commandDismissed = false;
		}}
	/>
</div>
