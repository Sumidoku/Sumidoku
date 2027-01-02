import assert from 'node:assert/strict';
import test from 'node:test';
import { MutationObserver, QueryClient } from '@tanstack/react-query';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';

async function makeVite() {
	return createServer({
		root: fileURLToPath(new URL('../', import.meta.url)),
		configFile: false,
		logLevel: 'silent',
		appType: 'custom',
		server: { middlewareMode: true }
	});
}

function pinBrowserLanguage(t: test.TestContext) {
	const original = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
	Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { language: 'en-US' } });
	t.after(() => {
		if (original) Object.defineProperty(globalThis, 'navigator', original);
		else Reflect.deleteProperty(globalThis, 'navigator');
	});
}

function mockNdjsonFetch(t: test.TestContext, lines: unknown[]) {
	const original = globalThis.fetch;
	const body = lines.map((line) => `${JSON.stringify(line)}\n`).join('');
	globalThis.fetch = (async () =>
		new Response(
			new ReadableStream({
				start(controller) {
					controller.enqueue(new TextEncoder().encode(body));
					controller.close();
				}
			}),
			{ status: 200, headers: { 'content-type': 'application/x-ndjson' } }
		)) as typeof fetch;
	t.after(() => {
		globalThis.fetch = original;
	});
}

const storedChapter = {
	id: 11,
	key: 'c1',
	title: 'Chapter 1',
	trashed: false,
	pageCount: 12,
	lastPageRead: 12,
	isRead: true,
	isBookmarked: false,
	lastReadAt: 100,
	isDownloaded: false,
	hasFinishedDownload: false
};

const rejected = {
	type: 'error',
	error: { code: 'empty_chapter_list', message: 'source returned no chapters; keeping existing chapters' }
};

for (const [name, partialChapters] of [
	['placeholder rows', [{ key: 'c1' }, { key: 'c2' }]],
	['an empty list', []]
] as const) {
	test(`a rejected chapter refresh invalidates ${name} so the kept list reloads`, async (t) => {
		pinBrowserLanguage(t);
		mockNdjsonFetch(t, [{ type: 'manga', manga: { key: 'm', chapters: partialChapters } }, rejected]);
		const vite = await makeVite();
		const qc = new QueryClient({ defaultOptions: { mutations: { retry: false } } });
		t.after(() => qc.clear());
		try {
			const { qk, refreshChaptersOptions } = await vite.ssrLoadModule('/src/api/hooks.ts');
			qc.setQueryData(qk.chapters(7), [storedChapter]);

			const observer = new MutationObserver(qc, refreshChaptersOptions(qc));
			const error = await observer.mutate(7).then(
				() => null,
				(e: unknown) => e
			);

			assert.equal((error as { code?: string } | null)?.code, 'empty_chapter_list');
			// The partial overwrote the stored list; without invalidation the page would keep showing it
			const cached = qc.getQueryData<{ id: number }[]>(qk.chapters(7));
			assert.equal(cached?.length, partialChapters.length);
			assert.ok(cached?.every((c) => c.id < 0));
			assert.equal(qc.getQueryState(qk.chapters(7))?.isInvalidated, true);
		} finally {
			await vite.close();
		}
	});
}

test('a successful chapter refresh stores the terminal list without invalidating it', async (t) => {
	pinBrowserLanguage(t);
	const finalList = [{ ...storedChapter, id: 12, key: 'c2', isRead: false }];
	mockNdjsonFetch(t, [
		{ type: 'manga', manga: { key: 'm', chapters: [{ key: 'c1' }] } },
		{ type: 'final', payload: finalList }
	]);
	const vite = await makeVite();
	const qc = new QueryClient({ defaultOptions: { mutations: { retry: false } } });
	t.after(() => qc.clear());
	try {
		const { qk, refreshChaptersOptions } = await vite.ssrLoadModule('/src/api/hooks.ts');
		qc.setQueryData(qk.chapters(7), [storedChapter]);

		const observer = new MutationObserver(qc, refreshChaptersOptions(qc));
		await observer.mutate(7);

		assert.deepEqual(qc.getQueryData(qk.chapters(7)), finalList);
		assert.equal(qc.getQueryState(qk.chapters(7))?.isInvalidated, false);
	} finally {
		await vite.close();
	}
});

test('empty_chapter_list has its own message instead of the generic bad_gateway text', async (t) => {
	pinBrowserLanguage(t);
	const vite = await makeVite();
	try {
		const { translateApiError } = await vite.ssrLoadModule('/src/i18n/index.ts');
		const message = translateApiError('empty_chapter_list', 'server fallback');
		assert.notEqual(message, 'server fallback');
		assert.notEqual(message, translateApiError('bad_gateway', 'server fallback'));
		assert.match(message, /kept/i);
	} finally {
		await vite.close();
	}
});
