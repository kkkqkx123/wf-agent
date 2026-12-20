/**
 * Live-region announcement for the focusable-disabled control pattern.
 *
 * A control rendered with `aria-disabled="true"` instead of the native
 * `disabled` attribute stays focusable, so assistive tech can hover and
 * read its title (the disable reason). The control swallows clicks itself;
 * this helper repeats the reason through a polite live region, including
 * on repeated clicks where the text did not change.
 */
export function createDisabledReasonAnnouncer(reason: () => string | undefined) {
	let announced = $state('');
	let timer: ReturnType<typeof setTimeout> | undefined;

	function announce(): void {
		const text = reason();
		if (!text) return;
		// Clear first so an identical reason is announced again on repeat clicks.
		announced = '';
		clearTimeout(timer);
		timer = setTimeout(() => (announced = text), 30);
	}

	$effect(() => () => clearTimeout(timer));

	return {
		get text() {
			return announced;
		},
		announce,
	};
}
