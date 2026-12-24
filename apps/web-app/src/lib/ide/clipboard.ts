import { ide, type IdeConn } from '#lib/stores/ide.svelte';
import {
	copyFsEntry,
	createFsEntry,
	deleteFsEntry,
	listFsTree,
	readFsFile,
	readFsRaw,
	base64ToBlob,
	renameFsEntry,
	uploadFsFile,
	writeFsFile,
} from '#lib/services/fs';
import { invalidateFsTreeIndex } from '#lib/utils/fs-tree-index';

export function baseName(path: string): string {
	return path.split('/').pop() ?? path;
}

/** Select every currently loaded entry of one connection (used by the select-all command). */
export function selectAllLoaded(conn?: IdeConn): void {
	const resolved = conn === undefined ? ide.mainDir() : conn;
	const paths: string[] = [];
	for (const [key, state] of ide.dirs) {
		if (key !== resolved && !key.startsWith(`${resolved}\n`)) continue;
		for (const entry of state.entries ?? []) {
			paths.push(entry.path);
		}
	}
	ide.setSelection(paths, resolved);
}

export function parentOf(path: string): string {
	return path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : '';
}

function joinPath(dir: string, name: string): string {
	return dir ? `${dir}/${name}` : name;
}

export interface BatchFailure {
	path: string;
	error: string;
}

function errorText(e: unknown): string {
	return e instanceof Error ? e.message : String(e);
}

async function refreshAfterWrite(touched: string[], conn?: IdeConn): Promise<void> {
	const resolved = conn === undefined ? ide.mainDir() : conn;
	const parents = new Set<string>();
	for (const path of touched) {
		parents.add(parentOf(path));
	}
	// Targeted: only direct parents render the changed entries, so only
	// they are invalidated instead of the whole ancestor chain.
	for (const dir of parents) {
		ide.invalidateDir(resolved, dir);
	}
	invalidateFsTreeIndex();
	// Reload every touched parent: invalidation alone leaves the tree showing
	// pre-mutation rows until an unrelated reload happens to cover them.
	for (const dir of parents) await ide.loadDir(resolved, dir, true);
	ide.invalidateGit(resolved, touched.filter((path) => path !== ''));
}

/** Paste the session clipboard into `destDir`. Same-connection cut uses
 * rename and copy uses the server copy; cross-connection paste copies file
 * content through the client so files can move between workspaces. */
export async function pasteClipboard(
	destDir: string,
	destConn?: IdeConn,
): Promise<{ ok: number; failed: BatchFailure[] }> {
	const clipboard = ide.clipboard;
	if (!clipboard || clipboard.paths.length === 0) return { ok: 0, failed: [] };
	const srcConn = clipboard.conn ?? ide.mainDir();
	const resolvedDest = destConn === undefined ? ide.mainDir() : destConn;
	if (srcConn !== resolvedDest) {
		return pasteAcrossConnections(clipboard.paths, srcConn, destDir, resolvedDest);
	}
	let ok = 0;
	const failed: BatchFailure[] = [];
	const touched: string[] = [destDir];
	const scope = ide.scopeOf(srcConn);
	for (const source of clipboard.paths) {
		const target = joinPath(destDir, baseName(source));
		if (source === target) {
			failed.push({ path: source, error: 'Source and destination match' });
			continue;
		}
		try {
			if (clipboard.mode === 'cut') {
				await renameFsEntry(source, target, scope);
				ide.retargetPath(source, target, srcConn);
			} else {
				await copyFsEntry(source, target, scope);
			}
			touched.push(source, target);
			ok += 1;
		} catch (e) {
			failed.push({ path: source, error: errorText(e) });
		}
	}
	await refreshAfterWrite(touched, srcConn);
	if (clipboard.mode === 'cut' && ok > 0 && failed.length === 0) ide.clearClipboard();
	else if (clipboard.mode === 'cut' && ok > 0) {
		ide.setClipboard({
			mode: 'cut',
			paths: failed.map((f) => f.path),
			conn: srcConn,
		});
	}
	return { ok, failed };
}

/** Client-side copy of files from one connection into another. Directories
 * are recreated and walked; cut additionally removes the source. */
async function pasteAcrossConnections(
	sources: string[],
	srcConn: IdeConn,
	destDir: string,
	destConn: IdeConn,
): Promise<{ ok: number; failed: BatchFailure[] }> {
	const srcScope = ide.scopeOf(srcConn);
	const destScope = ide.scopeOf(destConn);
	let ok = 0;
	const failed: BatchFailure[] = [];
	const touched: string[] = [destDir];
	const copyFileInto = async (source: string, target: string): Promise<void> => {
		const raw = await readFsRaw(source, srcScope);
		const blob = base64ToBlob(raw.content_base64, raw.mime);
		await uploadFsFile(target, blob, true, destScope);
	};
	const copyTreeInto = async (source: string, target: string): Promise<void> => {
		const tree = await listFsTree(source, 32, 5000, srcScope);
		await createFsEntry(target, true, destScope).catch(() => null);
		for (const entry of tree.entries) {
			const relative = entry.path === source ? '' : entry.path.slice(source.length + 1);
			const dest = relative ? joinPath(target, relative) : target;
			if (entry.is_dir) {
				await createFsEntry(dest, true, destScope).catch(() => null);
			} else {
				await copyFileInto(entry.path, dest);
			}
		}
	};
	for (const source of sources) {
		const target = joinPath(destDir, baseName(source));
		try {
			if (source === target && ide.clipboard?.mode === 'cut') {
				failed.push({ path: source, error: 'Source and destination match' });
				continue;
			}
			const probe = await readFsFile(source, srcScope).catch(() => null);
			if (probe === null) {
				// Directories have no file payload: copy the tree instead.
				await copyTreeInto(source, target);
			} else if (probe.is_binary || probe.truncated) {
				await copyFileInto(source, target);
			} else {
				await writeFsFile(target, probe.content ?? '', undefined, destScope);
			}
			touched.push(target);
			ok += 1;
		} catch (e) {
			failed.push({ path: source, error: errorText(e) });
		}
	}
	if (ide.clipboard?.mode === 'cut' && ok > 0) {
		const srcTouched: string[] = [];
		for (const source of sources) {
			try {
				await deleteFsEntry(source, srcScope);
				srcTouched.push(source);
			} catch (e) {
				failed.push({ path: source, error: errorText(e) });
			}
		}
		if (srcTouched.length > 0) await refreshAfterWrite(srcTouched, srcConn);
	}
	await refreshAfterWrite(touched, destConn);
	if (ide.clipboard?.mode === 'cut') ide.clearClipboard();
	return { ok, failed };
}

/** Delete every path of one connection, closing affected tabs. Continues past individual failures. */
export async function deletePaths(
	paths: string[],
	conn?: IdeConn,
): Promise<{ ok: number; failed: BatchFailure[] }> {
	const resolved = conn === undefined ? ide.mainDir() : conn;
	const scope = ide.scopeOf(resolved);
	let ok = 0;
	const failed: BatchFailure[] = [];
	const touched: string[] = [];
	for (const path of paths) {
		try {
			await deleteFsEntry(path, scope);
			touched.push(path);
			ok += 1;
		} catch (e) {
			failed.push({ path, error: errorText(e) });
		}
	}
	if (ok > 0) ide.closePaths(paths, resolved);
	ide.clearSelection();
	await refreshAfterWrite(touched.length > 0 ? touched : [''], resolved);
	return { ok, failed };
}

export interface UploadOutcome {
	uploaded: string[];
	conflicts: string[];
	failed: BatchFailure[];
}

/** Upload files into `destDir` of one connection. Existing paths report as
 * conflicts unless overwrite is set. */
export async function uploadFiles(
	destDir: string,
	files: Array<File | (Blob & { name?: string })>,
	options?: { overwrite?: boolean; names?: string[] },
	conn?: IdeConn,
): Promise<UploadOutcome> {
	const uploaded: string[] = [];
	const conflicts: string[] = [];
	const failed: BatchFailure[] = [];
	const touched: string[] = [destDir];
	const overwrite = options?.overwrite ?? false;
	const resolved = conn === undefined ? ide.mainDir() : conn;
	const scope = ide.scopeOf(resolved);
	for (let i = 0; i < files.length; i += 1) {
		const file = files[i];
		const rawName = options?.names?.[i] ?? (file instanceof File ? file.name : 'upload.bin');
		const clean = rawName.split('/').pop()?.trim() || 'upload.bin';
		const target = joinPath(destDir, clean);
		try {
			await uploadFsFile(target, file, overwrite, scope);
			uploaded.push(target);
			touched.push(target);
		} catch (e) {
			const message = errorText(e);
			if (!overwrite && /already exists/i.test(message)) conflicts.push(target);
			else failed.push({ path: target, error: message });
		}
	}
	if (uploaded.length > 0) await refreshAfterWrite(touched, resolved);
	return { uploaded, conflicts, failed };
}
