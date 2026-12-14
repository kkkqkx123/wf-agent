import { beforeEach, describe, expect, it } from 'vitest';
import {
	forgetSessionDirectory,
	recordSessionDirectory,
	sessionDirectory,
} from './session-directory';

function installSessionStorage(): Map<string, string> {
	const store = new Map<string, string>();
	(globalThis as Record<string, unknown>).sessionStorage = {
		getItem: (key: string) => (store.has(key) ? (store.get(key) as string) : null),
		setItem: (key: string, value: string) => {
			store.set(key, String(value));
		},
		removeItem: (key: string) => {
			store.delete(key);
		},
	};
	return store;
}

beforeEach(() => {
	installSessionStorage();
});

describe('recordSessionDirectory', () => {
	it('remembers the owning directory per session', () => {
		recordSessionDirectory('s1', '/srv/a');
		recordSessionDirectory('s2', '/srv/b');
		expect(sessionDirectory('s1')).toBe('/srv/a');
		expect(sessionDirectory('s2')).toBe('/srv/b');
	});

	it('returns undefined for unknown sessions', () => {
		expect(sessionDirectory('missing')).toBeUndefined();
	});

	it('clearing with undefined forgets the entry', () => {
		recordSessionDirectory('s1', '/srv/a');
		recordSessionDirectory('s1', undefined);
		expect(sessionDirectory('s1')).toBeUndefined();
	});

	it('ignores empty session ids', () => {
		recordSessionDirectory('', '/srv/a');
		expect(sessionDirectory('')).toBeUndefined();
	});
});

describe('forgetSessionDirectory', () => {
	it('drops the recorded directory', () => {
		recordSessionDirectory('s1', '/srv/a');
		forgetSessionDirectory('s1');
		expect(sessionDirectory('s1')).toBeUndefined();
	});

	it('ignores unknown sessions without throwing', () => {
		expect(() => forgetSessionDirectory('missing')).not.toThrow();
	});
});
