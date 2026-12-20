/**
 * Shared formatting for shortcut keycaps: converts a catalog/override hotkey
 * string (TanStack notation) into platform-appropriate display text. Mac
 * users see compact symbol keycaps (⌘K), Windows/Linux users see text labels
 * (Ctrl+K). Display only — event matching is handled by the hotkey manager.
 */

import { detectPlatform, formatForDisplay, type DisplayHotkey } from '@tanstack/hotkeys';

export type ShortcutPlatform = 'mac' | 'windows' | 'linux';

/** The platform keycaps are currently rendered for (defaults to 'linux' on the server). */
export function shortcutPlatform(): ShortcutPlatform {
	return detectPlatform();
}

/**
 * Format a hotkey string such as 'Mod+K' for display on the given platform.
 * Mac renders compact symbols ('⌘K'); other platforms render text labels
 * ('Ctrl+K'). An empty binding renders as an empty string.
 */
export function formatShortcut(
	combo: DisplayHotkey,
	platform: ShortcutPlatform = shortcutPlatform(),
): string {
	if (!combo) return '';
	return formatForDisplay(combo, {
		platform,
		// Compact symbol keycaps on macOS; the platform-default '+' separator
		// elsewhere keeps text labels readable.
		separatorToken: platform === 'mac' ? '' : undefined,
	});
}
