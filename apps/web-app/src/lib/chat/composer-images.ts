import type { AttachmentPayload, ImagePayload } from '#lib/services/streaming';
import type { ImageAttachment, MessageAttachment } from '#lib/types/models';

/** Wire mapping and retry memory for staged composer payloads.
 *
 * History stores image URLs only, so the send path remembers the display name
 * keyed by content hash and `retryLast` restores it instead of minting a
 * placeholder. Content and media type stay authoritative; the name is display
 * only. Kept out of the session controller because none of it is reactive.
 */

/** Wire form of a staged text attachment: truncated content plus marker. */
export function toAttachmentPayload(file: MessageAttachment): AttachmentPayload {
	return {
		name: file.name,
		content: file.content,
		...(file.truncated ? { truncated: true } : {}),
		...(typeof file.originalChars === 'number' ? { original_chars: file.originalChars } : {}),
	};
}

/** Wire form of a staged composer image: inline data or remote address. */
export function toImagePayload(image: ImageAttachment): ImagePayload {
	if (image.dataUrl.startsWith('data:')) {
		const header = image.dataUrl.slice('data:'.length);
		const comma = header.indexOf(',');
		const meta = comma >= 0 ? header.slice(0, comma) : header;
		const media = meta.split(';')[0] || image.mediaType;
		return {
			data: comma >= 0 ? header.slice(comma + 1) : '',
			...(media ? { media_type: media } : {}),
			...(image.detail ? { detail: image.detail } : {}),
		};
	}
	return { url: image.dataUrl, ...(image.detail ? { detail: image.detail } : {}) };
}

interface RememberedImage {
	name: string;
	mediaType?: string;
	detail?: ImageAttachment['detail'];
}

const IMAGE_NAME_STORE_KEY = 'wf-image-names-v1';
/** Cap on remembered names so the cache never grows without bound. */
const IMAGE_NAME_LIMIT = 200;

const imageNames = new Map<string, RememberedImage>();
let loaded = false;

/** Stable key for one inline image: length, rolling hash and both edges. */
export function imageCacheKey(dataUrl: string): string {
	let hash = 0;
	for (let index = 0; index < dataUrl.length; index += 1) {
		hash = (hash * 31 + dataUrl.charCodeAt(index)) | 0;
	}
	const head = dataUrl.slice(0, 64);
	const tail = dataUrl.length > 64 ? dataUrl.slice(-48) : '';
	return `${dataUrl.length}:${hash}:${head}:${tail}`;
}

function loadImageNames(): void {
	if (loaded) return;
	loaded = true;
	try {
		const raw = localStorage.getItem(IMAGE_NAME_STORE_KEY);
		if (!raw) return;
		const parsed = JSON.parse(raw) as Record<
			string,
			{ name?: unknown; mediaType?: unknown; detail?: unknown }
		>;
		for (const [key, value] of Object.entries(parsed)) {
			if (typeof value?.name === 'string') {
				imageNames.set(key, {
					name: value.name,
					...(typeof value.mediaType === 'string' ? { mediaType: value.mediaType } : {}),
					...(typeof value.detail === 'string'
						? { detail: value.detail as ImageAttachment['detail'] }
						: {}),
				});
			}
			if (imageNames.size > IMAGE_NAME_LIMIT) break;
		}
	} catch {
		// Best effort: a corrupt entry never blocks the turn.
	}
}

/** Remember display names of the images about to be sent. */
export function rememberImageNames(images: readonly ImageAttachment[]): void {
	if (images.length === 0) return;
	loadImageNames();
	let touched = false;
	for (const image of images) {
		if (!image.dataUrl || !image.name) continue;
		const key = imageCacheKey(image.dataUrl);
		if (imageNames.has(key)) continue;
		imageNames.set(key, {
			name: image.name,
			...(image.mediaType ? { mediaType: image.mediaType } : {}),
			...(image.detail ? { detail: image.detail } : {}),
		});
		touched = true;
	}
	if (!touched) return;
	try {
		const snapshot: Record<string, RememberedImage> = {};
		for (const [key, value] of imageNames.entries()) snapshot[key] = value;
		localStorage.setItem(IMAGE_NAME_STORE_KEY, JSON.stringify(snapshot));
	} catch {
		// Quota or private mode: the in-memory cache still serves this session.
	}
}

/** Display name for one retried image, falling back to the caller's label. */
export function restoreImageName(
	dataUrl: string,
	fallback: string,
	media?: string,
): RememberedImage {
	loadImageNames();
	const hit = imageNames.get(imageCacheKey(dataUrl));
	if (hit) return hit;
	return media ? { name: fallback, mediaType: media } : { name: fallback };
}
