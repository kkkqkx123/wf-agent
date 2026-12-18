/**
 * Four-step icon scale. Icons are sized by intent rather than by pixel
 * arithmetic, so the same kind of glyph does not drift by one or two pixels
 * between neighbouring panels. Numeric sizes stay available for canvas and
 * other runtime-measured cases.
 */
export const ICON_SIZE = {
	xs: 12,
	sm: 14,
	md: 16,
	lg: 20,
} as const;

export type IconSize = keyof typeof ICON_SIZE;

export type IconSizeLike = IconSize | number;

export function iconPixels(size: IconSizeLike = 'md'): number {
	return typeof size === 'number' ? size : ICON_SIZE[size];
}
