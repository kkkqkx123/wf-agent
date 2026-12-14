import { describe, expect, it } from 'vitest';
import { connPathFromFileUri, modelKeyFor, viewStateKeyFor } from './editor-models';

describe('modelKeyFor', () => {
	it('isolates the same path across connections', () => {
		expect(modelKeyFor('/srv/a', 'src/app.ts')).not.toBe(modelKeyFor('/srv/b', 'src/app.ts'));
	});

	it('keeps different paths apart within one connection', () => {
		expect(modelKeyFor('/srv/a', 'src/a.ts')).not.toBe(modelKeyFor('/srv/a', 'src/b.ts'));
	});
});

describe('viewStateKeyFor', () => {
	it('keeps per-pane cursor state independent for the same file', () => {
		expect(viewStateKeyFor('/srv/a', 'src/app.ts', 1)).not.toBe(
			viewStateKeyFor('/srv/a', 'src/app.ts', 2),
		);
	});

	it('derives from the model key so renames can retarget it', () => {
		expect(
			viewStateKeyFor('/srv/a', 'src/app.ts', 1).startsWith(modelKeyFor('/srv/a', 'src/app.ts')),
		).toBe(true);
	});
});

describe('connPathFromFileUri', () => {
	it('splits the owning connection from the path', () => {
		expect(
			connPathFromFileUri({ scheme: 'file', path: '/ide/src/app.ts', query: 'conn=%2Fsrv%2Fa' }),
		).toEqual({ conn: '/srv/a', path: 'src/app.ts' });
	});

	it('falls back to the main connection without a query', () => {
		expect(connPathFromFileUri({ scheme: 'file', path: '/ide/src/app.ts' })).toEqual({
			conn: '',
			path: 'src/app.ts',
		});
	});

	it('rejects non-file schemes and non-ide roots', () => {
		expect(connPathFromFileUri({ scheme: 'untitled', path: '/ide/src/app.ts' })).toBeNull();
		expect(connPathFromFileUri({ scheme: 'file', path: '/other/src/app.ts' })).toBeNull();
	});
});
