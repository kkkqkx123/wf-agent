import { beforeEach, describe, expect, it } from 'vitest';
import {
	addBackgroundConnection,
	readBackgroundConnections,
	removeBackgroundConnection,
	setDirectory,
} from './workspace';

function installStorage(): { local: Map<string, string>; session: Map<string, string> } {
	const local = new Map<string, string>();
	const session = new Map<string, string>();
	const apiFor = (store: Map<string, string>) => ({
		getItem: (key: string) => (store.has(key) ? (store.get(key) as string) : null),
		setItem: (key: string, value: string) => {
			store.set(key, String(value));
		},
		removeItem: (key: string) => {
			store.delete(key);
		},
		clear: () => store.clear(),
		get length() {
			return store.size;
		},
		key: (index: number) => [...store.keys()][index] ?? null,
	});
	(globalThis as Record<string, unknown>).localStorage = apiFor(local);
	(globalThis as Record<string, unknown>).sessionStorage = apiFor(session);
	return { local, session };
}

beforeEach(() => {
	installStorage();
});

describe('readBackgroundConnections', () => {
	it('starts empty without storage entries', () => {
		expect(readBackgroundConnections()).toEqual([]);
	});

	it('skips invalid entries, dedupes and caps the list', () => {
		const { local } = installStorage();
		local.set(
			'wf.connections.background',
			JSON.stringify([
				'/srv/a/',
				'relative',
				'/srv/a',
				42,
				'/srv/b',
				'/srv/c',
				'/srv/d',
				'/srv/e',
				'/srv/f',
				'/srv/g',
				'/srv/h',
				'/srv/i',
			]),
		);
		expect(readBackgroundConnections()).toEqual([
			'/srv/a',
			'/srv/b',
			'/srv/c',
			'/srv/d',
			'/srv/e',
			'/srv/f',
			'/srv/g',
			'/srv/h',
		]);
	});
});

describe('addBackgroundConnection', () => {
	it('normalizes and keeps the newest entry first', () => {
		addBackgroundConnection('/srv/a/');
		addBackgroundConnection('/srv/b');
		expect(readBackgroundConnections()).toEqual(['/srv/b', '/srv/a']);
	});

	it('re-adding an entry moves it to the front without duplicating', () => {
		addBackgroundConnection('/srv/a');
		addBackgroundConnection('/srv/b');
		addBackgroundConnection('/srv/a');
		expect(readBackgroundConnections()).toEqual(['/srv/a', '/srv/b']);
	});

	it('never stores the current main connection', () => {
		setDirectory('/srv/main');
		addBackgroundConnection('/srv/main');
		expect(readBackgroundConnections()).toEqual([]);
		addBackgroundConnection('/srv/bg');
		expect(readBackgroundConnections()).toEqual(['/srv/bg']);
	});

	it('rejects invalid spellings', () => {
		expect(() => addBackgroundConnection('relative/path')).toThrow();
		expect(() => addBackgroundConnection('   ')).toThrow();
	});
});

describe('removeBackgroundConnection', () => {
	it('drops one entry and keeps the rest', () => {
		addBackgroundConnection('/srv/a');
		addBackgroundConnection('/srv/b');
		expect(removeBackgroundConnection('/srv/a')).toEqual(['/srv/b']);
		expect(readBackgroundConnections()).toEqual(['/srv/b']);
	});

	it('ignores unknown directories without throwing', () => {
		expect(removeBackgroundConnection('/srv/missing')).toEqual([]);
	});
});

describe('setDirectory promotion', () => {
	it('promotes a background directory to main instead of duplicating it', () => {
		setDirectory('/srv/main');
		addBackgroundConnection('/srv/bg');
		setDirectory('/srv/bg');
		expect(readBackgroundConnections()).toEqual([]);
	});
});
