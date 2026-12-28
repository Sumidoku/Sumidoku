import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import {
	downloadGroupButtons,
	downloadGroupCounts,
	groupDownloads,
	resolveDownloadGroup
} from '../src/lib/downloadGroups.ts';
import type { Download, DownloadStatus } from '../src/api/types.ts';

function download(
	chapterId: number,
	status: DownloadStatus,
	overrides: Partial<Download> = {}
): Download {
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
		error: status === 'error' ? 'failed' : null,
		retries: 0,
		downloaded: status === 'downloading' ? 1 : null,
		total: status === 'downloading' ? 10 : null,
		createdAt: 1,
		updatedAt: 1,
		...overrides
	};
}

const MIXED: Download[] = [
	download(1, 'finished', { updatedAt: 50 }),
	download(2, 'queued', { createdAt: 30 }),
	download(3, 'error', { updatedAt: 10 }),
	download(4, 'paused', { createdAt: 20 }),
	download(5, 'downloading', { createdAt: 40 }),
	download(6, 'queued', { createdAt: 20 }),
	download(7, 'error', { updatedAt: 10 }),
	download(8, 'finished', { updatedAt: 80 }),
	download(9, 'downloading', { createdAt: 10 }),
	download(10, 'queued', { createdAt: 10 }),
	download(11, 'finished', { updatedAt: 50 })
];

test('mixed list orders active, errors, queue including paused, then finished with ties kept in server order', () => {
	const grouped = groupDownloads(MIXED);

	assert.deepEqual(grouped.active.map((it) => it.chapterId), [9, 5]);
	assert.deepEqual(grouped.errors.map((it) => it.chapterId), [3, 7]);
	assert.deepEqual(grouped.queue.map((it) => it.chapterId), [10, 4, 6, 2]);
	assert.deepEqual(grouped.finished.map((it) => it.chapterId), [8, 1, 11]);
	assert.deepEqual(
		grouped.all.map((it) => it.status),
		[
			'downloading',
			'downloading',
			'error',
			'error',
			'queued',
			'paused',
			'queued',
			'queued',
			'finished',
			'finished',
			'finished'
		]
	);
});

test('same-second queue from one manga sent newest first comes out oldest chapter first', () => {
	const grouped = groupDownloads([
		download(134, 'queued', { mangaId: 1, chapterNumber: 134, createdAt: 1000 }),
		download(60, 'queued', { mangaId: 1, chapterNumber: 60, createdAt: 1000 }),
		download(100, 'queued', { mangaId: 1, chapterNumber: 100, createdAt: 1000 })
	]);

	assert.deepEqual(grouped.queue.map((it) => it.chapterId), [60, 100, 134]);
});

test('same-second queue keeps fractional chapter numbers in order', () => {
	const grouped = groupDownloads([
		download(1, 'queued', { chapterNumber: 57, createdAt: 1000 }),
		download(2, 'queued', { chapterNumber: 56.5, createdAt: 1000 }),
		download(3, 'queued', { chapterNumber: 56, createdAt: 1000 })
	]);

	assert.deepEqual(grouped.queue.map((it) => it.chapterNumber), [56, 56.5, 57]);
});

test('same-second queue puts null chapter numbers last', () => {
	const grouped = groupDownloads([
		download(1, 'queued', { chapterNumber: null, createdAt: 1000 }),
		download(2, 'queued', { chapterNumber: 57, createdAt: 1000 }),
		download(3, 'queued', { chapterNumber: null, createdAt: 1000 }),
		download(4, 'queued', { chapterNumber: 56, createdAt: 1000 })
	]);

	assert.deepEqual(grouped.queue.map((it) => it.chapterId), [4, 2, 1, 3]);
});

test('same-second queue groups different manga without interleaving them', () => {
	const grouped = groupDownloads([
		download(201, 'queued', { mangaId: 2, chapterNumber: 1, createdAt: 1000 }),
		download(101, 'queued', { mangaId: 1, chapterNumber: 10, createdAt: 1000 }),
		download(202, 'queued', { mangaId: 2, chapterNumber: 2, createdAt: 1000 }),
		download(102, 'queued', { mangaId: 1, chapterNumber: 9, createdAt: 1000 })
	]);

	assert.deepEqual(grouped.queue.map((it) => it.chapterId), [102, 101, 201, 202]);
});

test('earlier createdAt still wins over a lower chapter number', () => {
	const grouped = groupDownloads([
		download(10, 'queued', { chapterNumber: 10, createdAt: 1001 }),
		download(60, 'queued', { chapterNumber: 60, createdAt: 1000 })
	]);

	assert.deepEqual(grouped.queue.map((it) => it.chapterNumber), [60, 10]);
});

test('counts cover mixed and empty lists and follow a row through queued, downloading and finished', () => {
	assert.deepEqual(downloadGroupCounts(MIXED), {
		all: 11,
		active: 2,
		errors: 2,
		queue: 4,
		finished: 3
	});
	assert.deepEqual(downloadGroupCounts([]), {
		all: 0,
		active: 0,
		errors: 0,
		queue: 0,
		finished: 0
	});

	let row = download(20, 'queued');
	assert.deepEqual(downloadGroupCounts([row]), {
		all: 1,
		active: 0,
		errors: 0,
		queue: 1,
		finished: 0
	});
	row = { ...row, status: 'downloading' };
	assert.deepEqual(downloadGroupCounts([row]), {
		all: 1,
		active: 1,
		errors: 0,
		queue: 0,
		finished: 0
	});
	row = { ...row, status: 'finished' };
	assert.deepEqual(downloadGroupCounts([row]), {
		all: 1,
		active: 0,
		errors: 0,
		queue: 0,
		finished: 1
	});
});

test('each group filters to its statuses and all keeps every row', () => {
	const grouped = groupDownloads(MIXED);
	const allowed: Record<string, DownloadStatus[]> = {
		active: ['downloading'],
		errors: ['error'],
		queue: ['queued', 'paused'],
		finished: ['finished']
	};

	for (const [group, statuses] of Object.entries(allowed)) {
		const rows = grouped[group as keyof typeof allowed];
		assert.ok(rows.every((it) => statuses.includes(it.status)), group);
		assert.deepEqual(
			rows.map((it) => it.chapterId).sort((a, b) => a - b),
			MIXED.filter((it) => statuses.includes(it.status))
				.map((it) => it.chapterId)
				.sort((a, b) => a - b),
			group
		);
	}
	assert.deepEqual(
		grouped.all.map((it) => it.chapterId).sort((a, b) => a - b),
		MIXED.map((it) => it.chapterId).sort((a, b) => a - b)
	);
});

test('errors button is absent without errors and an errors group falls back to all when the last error goes', () => {
	const withError = [download(1, 'error'), download(2, 'queued')];
	const errorCounts = downloadGroupCounts(withError);
	assert.deepEqual(downloadGroupButtons(errorCounts), [
		'all',
		'active',
		'errors',
		'queue',
		'finished'
	]);
	assert.equal(resolveDownloadGroup('errors', errorCounts), 'errors');

	const withoutError = withError.filter((it) => it.status !== 'error');
	const counts = downloadGroupCounts(withoutError);
	assert.deepEqual(downloadGroupButtons(counts), ['all', 'active', 'queue', 'finished']);
	assert.equal(resolveDownloadGroup('errors', counts), 'all');
	assert.equal(resolveDownloadGroup('queue', counts), 'queue');
	assert.deepEqual(downloadGroupButtons(downloadGroupCounts([])), [
		'all',
		'active',
		'queue',
		'finished'
	]);

	const source = readFileSync(
		new URL('../src/pages/DownloadsPage.tsx', import.meta.url),
		'utf8'
	).replace(/\r\n/g, '\n');
	assert.match(source, /groupDownloads\(items\)/);
	assert.match(source, /downloadGroupButtons\(counts\)/);
	assert.match(source, /resolveDownloadGroup\(view\.group, counts\)/);
	assert.match(source, /if \(view\.group === 'errors' && counts\.errors === 0\)/);
	assert.match(source, /setView\(\{ group: 'all', limit: PORTION_STEP \}\)/);
	assert.match(source, /aria-label=\{t\('downloads\.groupAria'\)\}/);
});

test('downloads page uses the shown group for select-all and keeps its button row scrolling on narrow screens', () => {
	const source = readFileSync(
		new URL('../src/pages/DownloadsPage.tsx', import.meta.url),
		'utf8'
	).replace(/\r\n/g, '\n');
	assert.doesNotMatch(source, /const ORDER/);
	assert.match(source, /const shown = grouped\[shownGroup\]/);
	assert.match(source, /shown\.filter\(\(it\) => selected\.has\(it\.chapterId\)\)/);
	assert.match(source, /new Set\(shown\.map\(\(it\) => it\.chapterId\)\)/);
	assert.match(source, /disabled=\{shown\.length === 0\}/);
	assert.match(source, /className="faint downloads-groups__empty">\{t\('downloads\.groupEmpty'\)\}/);

	const css = readFileSync(new URL('../src/pages/downloads.css', import.meta.url), 'utf8');
	const row = css.match(/\.downloads-groups\s*\{([^}]*)\}/)?.[1];
	assert.ok(row);
	assert.match(row, /\bmax-width:\s*100%;/);
	assert.match(row, /\bmin-width:\s*0;/);
	assert.match(row, /\boverflow-x:\s*auto;/);
});

test('every locale defines every new download group key', () => {
	const locales = ['en', 'de', 'es', 'fr', 'it', 'ja', 'ko', 'ru', 'zh-CN', 'zh-TW'];
	const keys = [
		'groupAll',
		'groupActive',
		'groupErrors',
		'groupQueue',
		'groupFinished',
		'groupEmpty',
		'groupAria'
	];
	const catalogs: Record<string, Record<string, string>> = {};
	for (const locale of locales) {
		const path = new URL(`../src/i18n/locales/${locale}/downloads.json`, import.meta.url);
		catalogs[locale] = JSON.parse(readFileSync(path, 'utf8')).downloads;
		for (const key of keys) {
			assert.equal(typeof catalogs[locale][key], 'string', `${locale}: ${key}`);
			assert.ok(catalogs[locale][key].trim().length > 0, `${locale}: ${key} is empty`);
		}
	}

	assert.equal(catalogs.ru.groupAll, 'Все');
	assert.equal(catalogs.ru.groupActive, 'Активные');
	assert.equal(catalogs.ru.groupErrors, 'Ошибки');
	assert.equal(catalogs.ru.groupQueue, 'Очередь');
	assert.equal(catalogs.ru.groupFinished, 'Завершённые');
	assert.equal(catalogs.ru.groupEmpty, 'Здесь пусто');
	assert.equal(catalogs.ru.groupAria, 'Группы загрузок');
});
