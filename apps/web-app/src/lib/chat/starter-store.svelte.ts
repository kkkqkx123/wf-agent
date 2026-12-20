import {
	listStarters,
	normalizeStarterLocale,
	toSuggestion,
	type ChatStarter,
	type StarterSuggestion,
} from '#lib/services/starters';

/** Shared starter loading state for the welcome screen and the composer bar.
 *
 * Both surfaces used to fetch starters on their own with slightly different
 * fallback rules; this store is the single loader and both read the same
 * reactive result.
 */
export class StarterStore {
	/** Resolved suggestions; null while a load is in flight. */
	suggestions = $state<StarterSuggestion[] | null>(null);
	/** False when the backend is unreachable and callers keep their
	 * built-in i18n suggestions. A reachable backend with an intentional
	 * hide (rows exist but all disabled) stays true with an empty list. */
	backendOk = $state(true);

	private request = 0;
	private loadedLocale = '';
	private inflight: { locale: string; promise: Promise<void> } | null = null;

	/**
	 * Load the suggestions for one locale.
	 *
	 * Rules (shared semantics): probe includes disabled rows so an
	 * intentional hide stays hidden instead of falling back; only a locale
	 * with no rows at all retries in English; an unreachable backend keeps
	 * `backendOk === false`. Same-locale repeats and concurrent calls share
	 * one request; a locale switch supersedes the previous load.
	 */
	async load(rawLocale: string): Promise<void> {
		const locale = normalizeStarterLocale(rawLocale) || 'en';
		if (this.loadedLocale === locale && this.suggestions !== null) return;
		if (this.inflight?.locale === locale) return this.inflight.promise;
		const promise = this.doLoad(locale);
		this.inflight = { locale, promise };
		try {
			await promise;
		} finally {
			if (this.inflight?.promise === promise) this.inflight = null;
		}
	}

	private async doLoad(locale: string): Promise<void> {
		const request = ++this.request;
		this.suggestions = null;
		try {
			const all = await listStarters({ locale, includeDisabled: true });
			if (request !== this.request) return;
			this.loadedLocale = locale;
			this.backendOk = true;
			this.suggestions = enabledOnly(all);
			if (this.suggestions.length > 0 || all.length > 0 || locale === 'en') return;
			await this.loadEnglish(request);
		} catch {
			if (request !== this.request) return;
			this.suggestions = [];
			this.backendOk = false;
		}
	}

	private async loadEnglish(request: number): Promise<void> {
		try {
			const englishAll = await listStarters({ locale: 'en', includeDisabled: true });
			if (request !== this.request) return;
			this.loadedLocale = 'en';
			this.backendOk = true;
			this.suggestions = enabledOnly(englishAll);
		} catch {
			if (request !== this.request) return;
			this.suggestions = [];
			this.backendOk = false;
		}
	}
}

/** Enabled rows only; the probe carried disabled rows to detect a hide. */
function enabledOnly(all: ChatStarter[]): StarterSuggestion[] {
	return all.filter((item) => item.enabled).map(toSuggestion);
}

export const starters = new StarterStore();
