import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

function read(rel: string): string {
	return readFileSync(new URL(rel, import.meta.url), 'utf8').replace(/\r\n/g, '\n');
}

// Select-all covers the whole shown group, so a per-row DELETE fan-out turns one click on a
// large Finished group into thousands of concurrent write transactions.
test('batch delete sends one POST /downloads/delete instead of per-row DELETEs', () => {
	const page = read('../src/pages/DownloadsPage.tsx');
	const start = page.indexOf('async function batchDelete()');
	assert.notEqual(start, -1, 'batchDelete must exist');
	const body = page.slice(start, page.indexOf('\n\t}\n', start));
	assert.match(body, /await deleteBatch\.mutateAsync\(ids\);/);
	assert.doesNotMatch(body, /Promise\.all/);
	assert.doesNotMatch(page, /api\(`\/downloads\/\$\{id\}`, \{ method: 'DELETE'/);

	const hooks = read('../src/api/hooks.ts');
	const hookStart = hooks.indexOf('export function useDeleteDownloadChapters()');
	assert.notEqual(hookStart, -1, 'useDeleteDownloadChapters must exist');
	const hookBody = hooks.slice(hookStart, hooks.indexOf('\n}\n', hookStart));
	assert.match(hookBody, /api<\{ deleted: number \}>\('\/downloads\/delete', \{/);
	assert.match(hookBody, /method: 'POST'/);
	assert.match(hookBody, /body: \{ chapterIds \}/);
});
