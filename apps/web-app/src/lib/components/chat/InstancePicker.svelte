<script lang="ts">
	/**
	 * Shared picker for the composer instances (agents, models). The list is
	 * grouped: pinned entries first, then recently used ones, then the full
	 * list, so opening the panel always shows every option with no manual
	 * expand step. The filter input sits outside the listbox and drives it
	 * as a combobox (aria-controls / aria-activedescendant), with the
	 * shared keyboard model handling movement and confirmation.
	 */
	import { tick } from 'svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import FloatingPanel from '#lib/ui/components/FloatingPanel.svelte';
	import ComboboxList from '#lib/ui/components/ComboboxList.svelte';
	import ComboboxOption from '#lib/ui/components/ComboboxOption.svelte';
	import { comboboxOptionId, moveComboboxActive } from '#lib/ui/combobox';
	import { cn } from '#lib/ui/cn';
	import type { IconName } from '#lib/ui/icons/paths';
	import { t } from '#lib/i18n';

	/** One selectable entry. */
	export interface PickerOption {
		/** Stable id of the entry. */
		id: string;
		/** Primary label. */
		label: string;
		/** Secondary line under the label. */
		detail?: string;
		/** Short marker on the label line. */
		badge?: string;
		/** Optional leading icon for the entry. When present the row and
		 * trigger prefer it over the shared fallback icon. */
		icon?: IconName;
	}

	interface Props {
		value?: string;
		/** Extra classes of the picker root. */
		class?: string;
		/** Every entry the picker can select. */
		options: PickerOption[];
		/** Ids of the pinned entries, most recently pinned first. */
		pinnedIds?: string[];
		/** Ids of the recently used entries, most recent first. */
		recentIds?: string[];
		/** Whether a value outside the list may be typed in. */
		allowFreeform?: boolean;
		/** Accessible name of the trigger. */
		ariaLabel: string;
		/** Text of the trigger while nothing is selected. */
		placeholder: string;
		/** Placeholder of the filter box. */
		filterPlaceholder: string;
		/** Text shown when the list has no entry. */
		emptyLabel: string;
		/** Icon of the trigger. */
		icon?: IconName;
		/** Width class of the trigger. */
		triggerClass?: string;
		activePicker?: string | null;
		pickerKey?: string;
		onActivate?: (key: string | null) => void;
		onClose?: () => void;
		/** Called when the user pins or unpins an entry. */
		onPin?: (id: string, pinned: boolean) => void;
	}

	let {
		value = $bindable(''),
		class: className = '',
		options,
		pinnedIds = [],
		recentIds = [],
		allowFreeform = false,
		ariaLabel,
		placeholder,
		filterPlaceholder,
		emptyLabel,
		icon = 'cpu',
		triggerClass = 'w-40',
		activePicker = undefined,
		pickerKey = 'instance',
		onActivate,
		onClose,
		onPin,
	}: Props = $props();

	/** DOM id of the listbox, shared with the filter input's aria wiring. */
	const listId = $props.id();

	let internalOpen = $state(false);
	const open = $derived(activePicker === undefined ? internalOpen : activePicker === pickerKey);
	let query = $state('');
	let trigger: HTMLButtonElement | null = $state(null);
	let filter: HTMLInputElement | null = $state(null);
	let activeIndex = $state(0);

	$effect(() => {
		if (open) void tick().then(() => filter?.focus());
	});

	const filtered = $derived.by(() => {
		const term = query.trim().toLowerCase();
		if (!term) return options;
		return options.filter((option) =>
			[option.label, option.id, option.detail ?? ''].join(' ').toLowerCase().includes(term),
		);
	});

	/** The pinned layer, in pin order. */
	const pinned = $derived(
		pinnedIds
			.map((id) => filtered.find((option) => option.id === id))
			.filter((option): option is PickerOption => option !== undefined),
	);

	/** The recently used layer, in recency order and without pinned entries. */
	const recent = $derived(
		recentIds
			.map((id) => filtered.find((option) => option.id === id))
			.filter(
				(option): option is PickerOption => option !== undefined && !pinnedIds.includes(option.id),
			),
	);

	const typed = $derived(query.trim());

	/** The remaining entries: filtered matches outside pinned and recent. */
	const remaining = $derived(
		filtered.filter((option) => !pinnedIds.includes(option.id) && !recentIds.includes(option.id)),
	);

	/** A typed freeform value that matches no listed entry gets its own row. */
	const freeformPending = $derived(
		allowFreeform && typed !== '' && !options.some((option) => option.id === typed),
	);

	/** Every selectable row in render order: pinned, recent, rest, freeform. */
	const flatOptions = $derived.by<PickerOption[]>(() => {
		const flat: PickerOption[] = [...pinned, ...recent, ...remaining];
		if (freeformPending) flat.push({ id: typed, label: typed, icon: 'pencil' });
		return flat;
	});

	// Keeps the highlight inside range when the result set shrinks.
	const clampedActive = $derived(Math.min(activeIndex, Math.max(0, flatOptions.length - 1)));
	const activeOptionId = $derived(
		flatOptions.length > 0 ? comboboxOptionId(listId, clampedActive) : null,
	);

	$effect(() => {
		// Reading the query restarts the highlight at the first row on every
		// keystroke; opening the panel does the same once.
		query.trim();
		if (open) activeIndex = 0;
	});

	/** The selected entry, so the trigger can show its label. */
	const selected = $derived(options.find((option) => option.id === value));
	const triggerIcon = $derived(selected?.icon ?? icon);

	function isPinned(id: string): boolean {
		return pinnedIds.includes(id);
	}

	function choose(id: string): void {
		value = id;
		close();
	}

	function openPanel(): void {
		query = '';
		if (activePicker === undefined) internalOpen = true;
		else onActivate?.(pickerKey);
	}

	function close(): void {
		query = '';
		if (activePicker === undefined) internalOpen = false;
		else onActivate?.(null);
		onClose?.();
	}

	async function togglePin(event: MouseEvent, id: string): Promise<void> {
		event.stopPropagation();
		await onPin?.(id, !isPinned(id));
	}

	function onFilterKeydown(event: KeyboardEvent): void {
		const next = moveComboboxActive(clampedActive, flatOptions.length, event.key, {
			wrap: true,
			pageSize: 8,
		});
		if (next !== null) {
			event.preventDefault();
			activeIndex = next;
			return;
		}
		if ((event.key === 'Enter' || event.key === 'Tab') && flatOptions.length > 0) {
			event.preventDefault();
			const option = flatOptions[clampedActive];
			if (option) choose(option.id);
		}
	}
</script>

{#snippet row(option: PickerOption, index: number)}
	<ComboboxOption
		id={comboboxOptionId(listId, index)}
		active={index === clampedActive}
		selected={value === option.id}
		onmouseover={() => (activeIndex = index)}
		onclick={() => choose(option.id)}
		class="px-1"
	>
		<div class="flex w-full items-center gap-1">
			<div class="flex min-w-0 flex-1 flex-col items-start gap-0.5 rounded-md px-1 py-1.5">
				<span class="flex w-full items-center gap-2">
					{#if option.icon}
						<Icon name={option.icon} size="sm" class="shrink-0 text-muted-foreground" />
					{/if}
					<span class="min-w-0 flex-1 truncate text-caption text-foreground">
						{option.label}
					</span>
					{#if option.badge}
						<span class="shrink-0 font-mono text-micro text-info">
							{option.badge}
						</span>
					{/if}
				</span>
				{#if option.detail}
					<span class="w-full truncate font-mono text-micro text-muted-foreground">
						{option.detail}
					</span>
				{/if}
			</div>
			{#if onPin}
				<button
					type="button"
					aria-label={isPinned(option.id)
						? t('chat.instancePicker.unpin', { name: option.label })
						: t('chat.instancePicker.pin', { name: option.label })}
					aria-pressed={isPinned(option.id)}
					onclick={(event) => void togglePin(event, option.id)}
					class="shrink-0 rounded-md p-1 text-muted-foreground transition-colors hover:text-foreground"
				>
					<Icon name="star" size="sm" />
				</button>
			{/if}
		</div>
	</ComboboxOption>
{/snippet}

<div class={cn(triggerClass, className)}>
	<button
		bind:this={trigger}
		type="button"
		aria-haspopup="listbox"
		aria-expanded={open}
		aria-label={ariaLabel}
		onclick={() => (open ? close() : openPanel())}
		class="flex h-9 w-full items-center gap-1.5 rounded-md border border-input bg-card px-2 text-caption text-foreground transition-colors hover:bg-[hsl(var(--state-hover))] focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-ring"
	>
		<Icon name={triggerIcon} size="sm" class="shrink-0 text-muted-foreground" />
		<span class={cn('min-w-0 flex-1 truncate text-left', !value && 'text-muted-foreground')}>
			{selected?.label ?? (value || placeholder)}
		</span>
		<Icon name="chevrons-up-down" size="xs" class="shrink-0 text-muted-foreground" />
	</button>

	<FloatingPanel
		anchor={trigger}
		{open}
		side="top"
		align="start"
		width="18rem"
		role="presentation"
		onClose={close}
	>
		<div class="p-1">
			<Input
				bind:element={filter}
				bind:value={query}
				size="sm"
				role="combobox"
				aria-expanded={open}
				aria-haspopup="listbox"
				aria-autocomplete="list"
				aria-controls={listId}
				aria-activedescendant={activeOptionId ?? undefined}
				onkeydown={onFilterKeydown}
				placeholder={filterPlaceholder}
				aria-label={filterPlaceholder}
				class="min-w-0 flex-1"
			/>
			<ComboboxList
				id={listId}
				activeId={activeOptionId}
				label={ariaLabel}
				empty={filtered.length === 0 && !freeformPending}
				emptyLabel={emptyLabel}
				class="mt-1 max-h-64"
			>
				{#if pinned.length > 0}
					<p class="px-2 py-1 text-micro uppercase tracking-wide text-muted-foreground" aria-hidden="true">
						{t('chat.instancePicker.pinned')}
					</p>
					{#each pinned as option (option.id)}
						{@render row(option, flatOptions.indexOf(option))}
					{/each}
				{/if}
				{#if recent.length > 0}
					<p class="px-2 py-1 text-micro uppercase tracking-wide text-muted-foreground" aria-hidden="true">
						{t('chat.instancePicker.recent')}
					</p>
					{#each recent as option (option.id)}
						{@render row(option, flatOptions.indexOf(option))}
					{/each}
				{/if}
				{#if remaining.length > 0}
					<p class="px-2 py-1 text-micro uppercase tracking-wide text-muted-foreground" aria-hidden="true">
						{t('chat.instancePicker.all', { count: filtered.length })}
					</p>
					{#each remaining as option (option.id)}
						{@render row(option, flatOptions.indexOf(option))}
					{/each}
				{/if}
				{#if freeformPending}
					<ComboboxOption
						id={comboboxOptionId(listId, flatOptions.length - 1)}
						active={flatOptions.length - 1 === clampedActive}
						selected={false}
						onmouseover={() => (activeIndex = flatOptions.length - 1)}
						onclick={() => choose(typed)}
					>
						<div class="flex w-full items-center gap-2 py-0.5">
							<Icon name="pencil" size="sm" class="text-muted-foreground" />
							<span class="min-w-0 flex-1 truncate font-mono text-micro text-foreground">
								{t('chat.instancePicker.useValue', { value: typed })}
							</span>
						</div>
					</ComboboxOption>
				{/if}
			</ComboboxList>
		</div>
	</FloatingPanel>
</div>
