import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { applyDownloadEvent } from '../src/lib/downloadEvents.ts';
import type { Download } from '../src/api/types.ts';

function download(chapterId: number, status: Download['status'] = 'finished'): Download {
	return {
		chapterId,
		mangaId: 1,
		mangaTitle: 'Manga',
		chapterTitle: `Chapter ${chapterId}`,
		chapterNumber: chapterId,
		volumeNumber: null,
		status,
		format: 'cbz',
		path: null,
		error: null,
		retries: 0,
		downloaded: null,
		total: null,
		createdAt: 1,
		updatedAt: 1
	};
}

function rows(count: number): Download[] {
	return Array.from({ length: count }, (_, i) => download(i + 1));
}

test('downloadPortion draws the first limit rows and reports whether more remain', async () => {
	const { downloadPortion } = await import('../src/lib/downloadGroups.ts');
	const many = rows(2023);
	const first = downloadPortion(many, 50);
	assert.equal(first.rows.length, 50);
	assert.deepEqual(
		first.rows.map((it) => it.chapterId),
		Array.from({ length: 50 }, (_, i) => i + 1)
	);
	assert.equal(first.more, true);
	assert.equal(first.rows[0], many[0]);

	const short = downloadPortion(rows(30), 50);
	assert.equal(short.rows.length, 30);
	assert.equal(short.more, false);

	const exact = downloadPortion(rows(50), 50);
	assert.equal(exact.rows.length, 50);
	assert.equal(exact.more, false);

	const empty = downloadPortion([], 50);
	assert.deepEqual(empty.rows, []);
	assert.equal(empty.more, false);
});

test('group change and the errors fallback both reset the portion limit to 50', () => {
	const source = readFileSync(
		new URL('../src/pages/DownloadsPage.tsx', import.meta.url),
		'utf8'
	).replace(/\r\n/g, '\n');
	assert.match(source, /const PORTION_STEP = 50;/);
	assert.match(source, /const \[view, setView\] = useState<\{ group: DownloadGroup; limit: number \}>\(\{\s*group: 'all',\s*limit: PORTION_STEP\s*\}\)/);
	assert.match(source, /function changeGroup\(next: DownloadGroup\) \{\s*if \(next === view\.group\) return;\s*setView\(\{ group: next, limit: PORTION_STEP \}\);/);
	assert.match(source, /if \(view\.group === 'errors' && counts\.errors === 0\) \{\s*setView\(\{ group: 'all', limit: PORTION_STEP \}\);/);
});

test('select all in a 2022-row group selects the whole shown group, not the drawn portion', () => {
	const source = readFileSync(
		new URL('../src/pages/DownloadsPage.tsx', import.meta.url),
		'utf8'
	).replace(/\r\n/g, '\n');
	assert.match(source, /const portion = downloadPortion\(shown, view\.limit\);/);
	assert.match(source, /\{portion\.rows\.map\(\(it\) => \(/);
	assert.match(source, /function toggleAll\(\) \{\s*setSelected\(allSelected \? new Set\(\) : new Set\(shown\.map\(\(it\) => it\.chapterId\)\)\);\s*\}/);
	assert.doesNotMatch(source, /new Set\(portion\.rows\.map/);
});

test('a progress event for one chapter keeps every other row object and the row memo is stable', () => {
	const items = rows(2023);
	const before = items.map((it) => it);
	const event = { type: 'progress' as const, chapterId: 1000, downloaded: 5, total: 10 };
	const updated = applyDownloadEvent(items, event);

	assert.notEqual(updated[999], before[999]);
	assert.equal(updated[999].status, 'downloading');
	assert.equal(updated[999].downloaded, 5);
	for (let i = 0; i < before.length; i += 1) {
		if (i === 999) continue;
		assert.equal(updated[i], before[i], `row ${i + 1} should keep its object`);
	}

	const row = readFileSync(
		new URL('../src/pages/DownloadRow.tsx', import.meta.url),
		'utf8'
	).replace(/\r\n/g, '\n');
	assert.match(row, /export const DownloadRow = memo\(function DownloadRow\(/);
	const page = readFileSync(
		new URL('../src/pages/DownloadsPage.tsx', import.meta.url),
		'utf8'
	).replace(/\r\n/g, '\n');
	assert.match(page, /const toggleSelected = useCallback\(/);
	assert.match(page, /const retryRow = useCallback\(/);
	assert.match(page, /const deleteRow = useCallback\(/);
	assert.match(page, /onToggleSelected=\{toggleSelected\}/);
	assert.match(page, /onRetry=\{retryRow\}/);
	assert.match(page, /onDelete=\{deleteRow\}/);
});
