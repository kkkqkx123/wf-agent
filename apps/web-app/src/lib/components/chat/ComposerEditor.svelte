<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
	import { chipClass } from '#lib/ui/components/variants';
	import { cn } from '#lib/ui/cn';
	import { comboboxOptionId, moveComboboxActive } from '#lib/ui/combobox';
	import { SLASH_COMMANDS } from '#lib/config/commands';
	import { isOnFirstLine, isOnLastLine } from '#lib/chat/composer-history';
	import type { ComposerDraft } from '#lib/chat/composer-draft.svelte';
	import { mentionOptionKey, type MentionSearch } from '#lib/chat/mention-search.svelte';
	import {
		atomicPastedRange,
		expandPastedText,
		pasteShouldCollapse,
		registeredPastedSpans,
		sanitizePastedText,
	} from '#lib/chat/composer-pasted';
	import type { MentionCandidate } from '#lib/services/mentions';
	import { mentionClass, mentionIcon } from '#lib/utils/mention-style';
	import { t } from '#lib/i18n';

	const MENTION_PAGE_SIZE = 5;

	interface Props {
		draft: ComposerDraft;
		search: MentionSearch;
		/** The caret sits behind an `@` fragment and the popup is open. */
		mentionVisible: boolean;
		/** Images cannot be staged for this executor. */
		imagesBlocked: boolean;
		busy: boolean;
		fullscreen?: boolean;
		grow?: boolean;
		onsubmit: () => void;
		onstop: () => void;
		/** Commit a picked candidate; the composer owns the insertion. */
		onpick: (hit: MentionCandidate) => void;
		ondismissMentions: () => void;
		/** A keystroke landed in the draft; the mention popup may reopen. */
		onTyped: () => void;
		/** Shared with the assembly layer, which owns caret reads for the
		 * mention fragment and the picker insertion point. */
		element?: HTMLTextAreaElement | null;
	}

	let {
		draft,
		search,
		mentionVisible,
		imagesBlocked,
		busy,
		fullscreen = false,
		grow = false,
		onsubmit,
		onstop,
		onpick,
		ondismissMentions,
		onTyped,
		element = $bindable(null),
	}: Props = $props();

	let clearArmed = $state(false);

	// While the mention popup is open the textarea drives the shared
	// combobox list: aria-controls points at the picker's listbox and the
	// active descendant at the highlighted option row.
	const activeOptionId = $derived(
		mentionVisible && search.listId && search.selected
			? comboboxOptionId(search.listId, mentionOptionKey(search.selected))
			: undefined,
	);

	// Leaving history browsing disarms the clear action raised inside it.
	$effect(() => {
		if (!draft.historyBrowsing) clearArmed = false;
	});

	function placeCaret(offset: number | null): void {
		if (offset === null) return;
		element?.focus();
		element?.setSelectionRange(offset, offset);
	}

	function onInput(): void {
		onTyped();
		draft.exitHistory();
		draft.prunePastedParts();
		draft.persist();
	}

	function onPaste(event: ClipboardEvent): void {
		const data = event.clipboardData;
		if (!data) return;
		// Prefer file entries from items (present even when the legacy
		// files list is empty in some browsers); fall back to files.
		const fromItems = Array.from(data.items ?? []).flatMap((item) => {
			if (item.kind !== 'file') return [];
			const file = item.getAsFile();
			return file ? [file] : [];
		});
		const files = fromItems.length > 0 ? fromItems : Array.from(data.files ?? []);
		const raw = data.getData('text/plain');
		if (files.length > 0) {
			event.preventDefault();
			void draft.addFiles(files, imagesBlocked);
			if (raw.trim()) {
				const start = element?.selectionStart ?? draft.draft.length;
				const end = element?.selectionEnd ?? start;
				const caret = draft.insertPasted(raw, start, end);
				onInput();
				placeCaret(caret);
			}
			return;
		}
		if (!raw) return;
		const cleaned = sanitizePastedText(raw);
		if (!cleaned.trim()) {
			event.preventDefault();
			return;
		}
		// Short clean text keeps the browser's native paste and undo stack;
		// cleaned or oversized bodies are inserted through the draft model.
		if (cleaned === raw && !pasteShouldCollapse(cleaned)) return;
		event.preventDefault();
		const start = element?.selectionStart ?? draft.draft.length;
		const end = element?.selectionEnd ?? start;
		const caret = draft.insertPasted(raw, start, end);
		onInput();
		placeCaret(caret);
	}

	function onCopy(event: ClipboardEvent): void {
		const start = element?.selectionStart ?? 0;
		const end = element?.selectionEnd ?? start;
		if (start === end) return;
		const spans = registeredPastedSpans(draft.draft, draft.pastedParts);
		if (!spans.some((span) => span.start < end && span.end > start)) return;
		event.preventDefault();
		const range = atomicPastedRange(start, end, spans);
		const selected = draft.draft.slice(range.start, range.end);
		event.clipboardData?.setData('text/plain', expandPastedText(selected, draft.pastedParts));
	}

	function onClick(): void {
		const current = element;
		if (!current || current.selectionStart !== current.selectionEnd) return;
		const pos = current.selectionStart;
		const hit = registeredPastedSpans(draft.draft, draft.pastedParts).find(
			(span) => span.start < pos && pos < span.end,
		);
		if (hit) placeCaret(hit.end);
	}

	function onDrop(event: DragEvent): void {
		const files = event.dataTransfer?.files;
		if (files && files.length > 0) {
			event.preventDefault();
			void draft.addFiles(files, imagesBlocked);
		}
	}

	/** Mode shortcuts stay discoverable while the popup is open. */
	function handleMentionShortcut(event: KeyboardEvent): boolean {
		if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) return false;
		const modes = {
			'1': 'all',
			'2': 'files-and-dirs',
			'3': 'directories',
			'4': 'resources',
		} as const;
		const mode = modes[event.key as keyof typeof modes];
		if (!mode) return false;
		event.preventDefault();
		search.setMode(mode);
		return true;
	}

	/**
	 * Mention popup keyboard model, driven by the shared combobox math:
	 * movement through the shared primitive, Enter/Tab confirm, Escape
	 * falling through to the dismiss branch in `onKey`. Scrolling of the
	 * active row is owned by `ComboboxOption` itself.
	 */
	function handleMentionKey(event: KeyboardEvent): boolean {
		if (search.filtered.length === 0 && event.key !== 'Escape') return false;
		const next = moveComboboxActive(search.selectedIndex, search.filtered.length, event.key, {
			wrap: true,
			pageSize: MENTION_PAGE_SIZE,
		});
		if (next !== null) {
			event.preventDefault();
			search.selectedIndex = next;
			return true;
		}
		if ((event.key === 'Enter' || event.key === 'Tab') && search.selected) {
			event.preventDefault();
			onpick(search.selected);
			return true;
		}
		return false;
	}

	function onKey(event: KeyboardEvent): void {
		if (mentionVisible && handleMentionShortcut(event)) return;
		if (mentionVisible && handleMentionKey(event)) return;
		if (mentionVisible && event.key === 'Escape') {
			event.preventDefault();
			ondismissMentions();
			return;
		}
		if (!mentionVisible && event.key === 'Escape' && draft.historyBrowsing) {
			event.preventDefault();
			clearArmed = false;
			placeCaret(draft.abandonHistory());
			return;
		}
		if (
			!mentionVisible &&
			event.key === 'Delete' &&
			event.shiftKey &&
			!event.ctrlKey &&
			!event.metaKey &&
			!event.altKey &&
			draft.historyBrowsing
		) {
			event.preventDefault();
			clearArmed = false;
			placeCaret(draft.forgetRecalled());
			return;
		}
		if (
			!mentionVisible &&
			(event.key === 'ArrowUp' || event.key === 'ArrowDown') &&
			!event.ctrlKey &&
			!event.metaKey &&
			!event.altKey &&
			!event.shiftKey
		) {
			const cursor = element?.selectionStart ?? draft.draft.length;
			const selectionEnd = element?.selectionEnd ?? draft.draft.length;
			if (cursor === selectionEnd) {
				const atEdge =
					event.key === 'ArrowUp'
						? isOnFirstLine(draft.draft, cursor)
						: isOnLastLine(draft.draft, cursor);
				if (atEdge) {
					const offset = draft.recall(event.key === 'ArrowUp' ? -1 : 1);
					if (offset !== null) {
						event.preventDefault();
						placeCaret(offset);
						return;
					}
				}
			}
		}
		if (
			!mentionVisible &&
			(event.key === 'ArrowLeft' || event.key === 'ArrowRight') &&
			!event.ctrlKey &&
			!event.metaKey &&
			!event.altKey &&
			!event.shiftKey
		) {
			const pos = element?.selectionStart ?? draft.draft.length;
			if (pos === (element?.selectionEnd ?? pos)) {
				const spans = registeredPastedSpans(draft.draft, draft.pastedParts);
				const hit =
					event.key === 'ArrowLeft'
						? spans.find((span) => span.start < pos && pos <= span.end)
						: spans.find((span) => span.start <= pos && pos < span.end);
				if (hit) {
					event.preventDefault();
					placeCaret(event.key === 'ArrowLeft' ? hit.start : hit.end);
					return;
				}
			}
		}
		// Treat folded pastes as atomic chips for selection and deletion so
		// a partial edit can never strand half a label behind its body.
		if (
			(event.key === 'Backspace' || event.key === 'Delete') &&
			!event.shiftKey &&
			!event.ctrlKey &&
			!event.metaKey &&
			!event.altKey
		) {
			const start = element?.selectionStart ?? draft.draft.length;
			const end = element?.selectionEnd ?? start;
			const spans = registeredPastedSpans(draft.draft, draft.pastedParts);
			if (start !== end) {
				if (spans.some((span) => span.start < end && span.end > start)) {
					event.preventDefault();
					const range = atomicPastedRange(start, end, spans);
					const caret = draft.deleteRange(range.start, range.end);
					draft.prunePastedParts();
					onInput();
					placeCaret(caret);
					return;
				}
			} else {
				const hit =
					event.key === 'Backspace'
						? spans.find((span) => span.start < start && start <= span.end)
						: spans.find((span) => span.start <= start && start < span.end);
				if (hit) {
					event.preventDefault();
					let delEnd = hit.end;
					if (draft.draft[delEnd] === ' ') delEnd += 1;
					const caret = draft.deleteRange(hit.start, delEnd);
					draft.prunePastedParts();
					onInput();
					placeCaret(caret);
					return;
				}
			}
		}
		// Typing while the caret sits inside a chip appends after the chip
		// instead of splitting its label.
		const active = element;
		if (
			event.key.length === 1 &&
			!event.ctrlKey &&
			!event.metaKey &&
			!event.altKey &&
			active &&
			active.selectionStart === active.selectionEnd
		) {
			const pos = active.selectionStart;
			const hit = registeredPastedSpans(draft.draft, draft.pastedParts).find(
				(span) => span.start < pos && pos < span.end,
			);
			if (hit) {
				event.preventDefault();
				const caret = draft.insertRaw(event.key, hit.end, hit.end);
				onInput();
				placeCaret(caret);
				return;
			}
		}
		// Delete an entire mention token when Backspace lands at its end,
		// so a half-deleted reference cannot linger in the draft.
		if (event.key === 'Backspace' && !event.shiftKey && !event.ctrlKey && !event.metaKey) {
			const cursor = element?.selectionStart ?? draft.draft.length;
			const selectionEnd = element?.selectionEnd ?? draft.draft.length;
			if (cursor === selectionEnd) {
				const hit = draft.mentionChips.find((chip) =>
					draft.draft.slice(0, cursor).endsWith(chip.text),
				);
				if (hit) {
					event.preventDefault();
					placeCaret(draft.removeMentionAt(cursor - hit.text.length, hit.text.length));
					return;
				}
			}
		}
		if (event.key === 'Enter' && !event.shiftKey) {
			event.preventDefault();
			onsubmit();
		}
	}
</script>

{#if draft.mentionChips.length > 0}
	<div class="mb-2 flex flex-wrap gap-1.5" aria-label={t('chat.composer.mentionsInDraft')}>
		{#each draft.mentionChips as chip (chip.text)}
			<span
				class={chipClass(
					'neutral',
					true,
					cn('border-border/70 bg-muted/60', mentionClass(chip.kind ?? '', chip.text)),
				)}
				title={chip.text}
			>
				<button
					type="button"
					class="inline-flex items-center gap-1 hover:text-foreground"
					aria-label={t('chat.composer.focusMention', { name: chip.text })}
					onclick={() => {
						element?.focus();
						const offset = draft.offsetOf(chip.text);
						if (offset >= 0) {
							element?.setSelectionRange(offset, offset + chip.text.length);
						}
					}}
				>
					<Icon name={mentionIcon(chip.kind ?? '', chip.text)} size="xs" />
					{chip.text}
				</button>
				<button
					type="button"
					aria-label={t('chat.composer.removeMention', { name: chip.text })}
					class="ml-0.5 hover:text-foreground"
					onclick={(event) => {
						event.stopPropagation();
						placeCaret(draft.removeMention(chip.text));
					}}
				>
					×
				</button>
			</span>
		{/each}
		{#if draft.mentionOverLimit > 0}
			<p class="w-full text-micro text-muted-foreground">
				{t('chat.composer.mentionOverLimit', { count: draft.mentionOverLimit })}
			</p>
		{/if}
	</div>
{/if}

{#if draft.historyBrowsing}
	<div
		class="mb-1 flex flex-wrap items-center gap-2"
		aria-label={t('chat.composer.historyBrowsing')}
	>
		<span class="text-micro text-muted-foreground">{t('chat.composer.historyBrowsing')}</span>
		<button
			type="button"
			onclick={() => placeCaret(draft.forgetRecalled())}
			class="px-2 text-micro text-info hover:underline"
		>
			{t('chat.composer.historyForget')}
		</button>
		{#if clearArmed}
			<button
				type="button"
				onclick={() => {
					clearArmed = false;
					placeCaret(draft.clearHistory());
				}}
				class="px-2 text-micro text-warning hover:underline"
			>
				{t('chat.composer.historyClearConfirm')}
			</button>
		{:else}
			<button
				type="button"
				onclick={() => (clearArmed = true)}
				class="px-2 text-micro text-info hover:underline"
			>
				{t('chat.composer.historyClear')}
			</button>
		{/if}
	</div>
{/if}

<Textarea
	bind:element
	bind:value={draft.draft}
	oninput={onInput}
	onkeydown={onKey}
	onpaste={onPaste}
	oncopy={onCopy}
	onclick={onClick}
	ondrop={onDrop}
	ondragover={(event) => event.preventDefault()}
	rows={4}
	placeholder={t('chat.composer.placeholder')}
	aria-label={t('chat.composer.ariaLabel')}
	role={mentionVisible ? 'combobox' : undefined}
	aria-expanded={mentionVisible}
	aria-haspopup={mentionVisible ? 'listbox' : undefined}
	aria-autocomplete={mentionVisible ? 'list' : undefined}
	aria-controls={mentionVisible ? (search.listId ?? undefined) : undefined}
	aria-activedescendant={activeOptionId}
	class={cn(
		'resize-none overflow-y-auto',
		fullscreen ? 'min-h-48 flex-1' : grow ? 'min-h-28 flex-1' : 'max-h-[32vh] min-h-28',
	)}
/>

<div class="flex flex-wrap items-center gap-2">
	<p class="min-w-0 flex-1 text-micro text-muted-foreground">
		{t('chat.composer.hintsEnter')}{#if busy}
			· {t('chat.composer.hintsQueue')}{/if} · {SLASH_COMMANDS.map(
			(command) => `/${command.name}`,
		).join(' ')} · {t('chat.composer.hintsMentions')} · {t('chat.composer.hintsAttach')}
	</p>
	{#if busy}
		<Button size="sm" variant="outline" onclick={onstop}>
			<Icon name="square" size="sm" />
			{t('chat.composer.stop')}
		</Button>
	{:else}
		<Button
			variant="brand"
			size="sm"
			disabled={!draft.hasContent && draft.queue.length === 0}
			onclick={onsubmit}
		>
			<Icon name="arrow-up" size="sm" />
			{draft.queue.length > 0
				? t('chat.composer.sendQueued', {
						count: draft.queue.length + (draft.hasContent ? 1 : 0),
					})
				: t('chat.composer.send')}
		</Button>
	{/if}
</div>
