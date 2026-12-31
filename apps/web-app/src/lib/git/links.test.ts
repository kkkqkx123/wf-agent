import { describe, expect, it } from 'vitest';
import {
	branchWebUrl,
	commitWebUrl,
	fileWebUrl,
	locateRemote,
	parseRemoteUrl,
	remoteWebUrl,
} from './links';

describe('remote links', () => {
	it('parses https, scp-style ssh and ssh:// remotes', () => {
		expect(parseRemoteUrl('https://github.com/acme/app.git')).toEqual({
			host: 'github.com',
			path: 'acme/app',
		});
		expect(parseRemoteUrl('git@github.com:acme/app.git')).toEqual({
			host: 'github.com',
			path: 'acme/app',
		});
		expect(parseRemoteUrl('ssh://git@gitlab.example.com/team/sub/app.git')).toEqual({
			host: 'gitlab.example.com',
			path: 'team/sub/app',
		});
		expect(parseRemoteUrl('git://code.example.com/acme/app')).toEqual({
			host: 'code.example.com',
			path: 'acme/app',
		});
	});

	it('rejects local paths and malformed remotes', () => {
		expect(parseRemoteUrl('/tmp/repo')).toBeNull();
		expect(parseRemoteUrl('./repo')).toBeNull();
		expect(parseRemoteUrl('not a remote')).toBeNull();
		expect(parseRemoteUrl('https://example.com/only-one')).toBeNull();
		expect(parseRemoteUrl('')).toBeNull();
	});

	it('detects built-in providers and applies custom domain mappings first', () => {
		expect(locateRemote('git@github.com:acme/app.git')?.provider).toBe('github');
		expect(locateRemote('https://bitbucket.org/acme/app.git')?.provider).toBe('bitbucket');
		expect(
			locateRemote('git@git.internal.example:team/app.git', [
				{ domain: 'git.internal.example', provider: 'gitlab' },
			])?.provider,
		).toBe('gitlab');
		expect(
			locateRemote('https://github.com/acme/app.git', [
				{ domain: 'github.com', provider: 'gitea' },
			])?.provider,
		).toBe('gitea');
		expect(locateRemote('https://unknown.example/acme/app.git')?.provider).toBeNull();
	});

	it('builds commit and branch urls per provider', () => {
		const sha = 'abc123';
		expect(commitWebUrl('https://github.com/acme/app.git', sha)).toBe(
			'https://github.com/acme/app/commit/abc123',
		);
		expect(commitWebUrl('https://gitlab.com/acme/app.git', sha)).toBe(
			'https://gitlab.com/acme/app/-/commit/abc123',
		);
		expect(commitWebUrl('https://bitbucket.org/acme/app.git', sha)).toBe(
			'https://bitbucket.org/acme/app/commits/abc123',
		);
		expect(commitWebUrl('https://codeberg.org/acme/app.git', sha)).toBe(
			'https://codeberg.org/acme/app/commit/abc123',
		);
		expect(branchWebUrl('https://github.com/acme/app.git', 'feature/x')).toBe(
			'https://github.com/acme/app/tree/feature/x',
		);
		expect(branchWebUrl('https://gitlab.com/acme/app.git', 'main')).toBe(
			'https://gitlab.com/acme/app/-/tree/main',
		);
		expect(branchWebUrl('https://bitbucket.org/acme/app.git', 'main')).toBe(
			'https://bitbucket.org/acme/app/src/main',
		);
		expect(branchWebUrl('https://codeberg.org/acme/app.git', 'main')).toBe(
			'https://codeberg.org/acme/app/src/branch/main',
		);
	});

	it('returns null when the remote cannot be mapped', () => {
		expect(commitWebUrl('https://unknown.example/acme/app.git', 'abc')).toBeNull();
		expect(branchWebUrl('', 'main')).toBeNull();
		expect(remoteWebUrl('/tmp/repo')).toBeNull();
		expect(remoteWebUrl('git@github.com:acme/app.git')).toBe('https://github.com/acme/app');
	});

	it('builds file line urls per provider', () => {
		expect(fileWebUrl('https://github.com/acme/app.git', 'main', 'src/a b.ts', 12)).toBe(
			'https://github.com/acme/app/blob/main/src/a%20b.ts#L12',
		);
		expect(fileWebUrl('https://gitlab.com/acme/app.git', 'feature/x', 'src/a.ts')).toBe(
			'https://gitlab.com/acme/app/-/blob/feature/x/src/a.ts',
		);
		expect(fileWebUrl('https://bitbucket.org/acme/app.git', 'main', 'a.ts', 3)).toBe(
			'https://bitbucket.org/acme/app/src/main/a.ts#lines-3',
		);
		expect(fileWebUrl('https://github.com/acme/app.git', '', 'a.ts', 1)).toBeNull();
		expect(fileWebUrl('https://unknown.example/a/b.git', 'main', 'a.ts')).toBeNull();
	});
});
