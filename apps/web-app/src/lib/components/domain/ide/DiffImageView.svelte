<script lang="ts">
	import {
		objectUrlForBase64,
		revokeObjectUrl,
		mimeForPreviewableImage,
	} from '#lib/utils/image-preview';
	import { t } from '#lib/i18n';

	interface Props {
		path: string;
		leftBase64: string | null;
		rightBase64: string | null;
		leftLabel: string;
		rightLabel: string;
		leftMissing?: boolean;
		rightMissing?: boolean;
		truncated?: boolean;
	}

	let {
		path,
		leftBase64,
		rightBase64,
		leftLabel,
		rightLabel,
		leftMissing = false,
		rightMissing = false,
		truncated = false,
	}: Props = $props();

	let leftUrl = $state<string | null>(null);
	let rightUrl = $state<string | null>(null);
	let leftSize = $state<string | null>(null);
	let rightSize = $state<string | null>(null);

	const identical = $derived(
		leftBase64 !== null && rightBase64 !== null && leftBase64 === rightBase64,
	);

	$effect(() => {
		const mime = mimeForPreviewableImage(path);
		const nextLeft = leftBase64 ? objectUrlForBase64(leftBase64, mime) : null;
		const nextRight = rightBase64 ? objectUrlForBase64(rightBase64, mime) : null;
		leftUrl = nextLeft;
		rightUrl = nextRight;
		leftSize = null;
		rightSize = null;
		return () => {
			if (nextLeft) revokeObjectUrl(nextLeft);
			if (nextRight) revokeObjectUrl(nextRight);
		};
	});

	function onImageLoad(event: Event, target: 'left' | 'right'): void {
		const image = event.currentTarget as HTMLImageElement | null;
		if (!image) return;
		const size = `${image.naturalWidth} × ${image.naturalHeight}`;
		if (target === 'left') leftSize = size;
		else rightSize = size;
	}
</script>

<div class="flex h-full min-h-0 flex-col">
	{#if identical}
		<p class="border-b border-border px-3 py-1 text-micro text-muted-foreground">
			{t('page.ide.diffImageSame')}
		</p>
	{:else if truncated}
		<p class="border-b border-warning/30 bg-warning/10 px-3 py-1 text-micro text-warning">
			{t('page.ide.diffImageTruncated')}
		</p>
	{/if}
	<div class="flex min-h-0 flex-1 gap-2 overflow-auto p-3">
		<figure class="flex min-h-0 min-w-0 flex-1 flex-col items-center gap-2">
			<figcaption class="text-micro text-muted-foreground">
				{leftLabel}{leftSize ? ` · ${leftSize}` : ''}
			</figcaption>
			{#if leftUrl}
				<img
					src={leftUrl}
					alt={leftLabel}
					class="max-h-full max-w-full object-contain"
					onload={(event) => onImageLoad(event, 'left')}
				/>
			{:else}
				<p class="text-caption text-muted-foreground">
					{leftMissing ? t('page.ide.diffImageMissing') : t('page.ide.binaryDesc')}
				</p>
			{/if}
		</figure>
		<figure class="flex min-h-0 min-w-0 flex-1 flex-col items-center gap-2">
			<figcaption class="text-micro text-muted-foreground">
				{rightLabel}{rightSize ? ` · ${rightSize}` : ''}
			</figcaption>
			{#if rightUrl}
				<img
					src={rightUrl}
					alt={rightLabel}
					class="max-h-full max-w-full object-contain"
					onload={(event) => onImageLoad(event, 'right')}
				/>
			{:else}
				<p class="text-caption text-muted-foreground">
					{rightMissing ? t('page.ide.diffImageMissing') : t('page.ide.binaryDesc')}
				</p>
			{/if}
		</figure>
	</div>
</div>
