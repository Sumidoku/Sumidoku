import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer } from 'vite';

const idle = {
	status: 'idle',
	total: 0,
	processed: 0,
	startedAt: null,
	finishedAt: null,
	error: null,
	cancelRequested: false
};

test('cache settings show progress, cancel and the result of the last run', async () => {
	const vite = await createServer({
		root: fileURLToPath(new URL('../', import.meta.url)),
		configFile: false,
		logLevel: 'silent',
		appType: 'custom',
		server: { middlewareMode: true }
	});
	try {
		const { default: i18n } = await vite.ssrLoadModule('/src/i18n');
		await i18n.changeLanguage('en');
		const { qk } = await vite.ssrLoadModule('/src/api/hooks.ts');
		const { ChapterCacheReconcile } = await vite.ssrLoadModule(
			'/src/pages/settings/ChapterCacheReconcile.tsx'
		);
		const render = (status: object) => {
			const qc = new QueryClient();
			qc.setQueryData(qk.chapterCacheReconcile, { ...idle, ...status });
			const html = renderToStaticMarkup(
				createElement(QueryClientProvider, { client: qc }, createElement(ChapterCacheReconcile))
			);
			qc.clear();
			return html;
		};

		const running = render({ status: 'running', total: 10, processed: 4, startedAt: 1 });
		assert.match(running, /Processed 4 of 10/);
		assert.match(running, /aria-valuenow="40"/);
		assert.match(running, />Cancel</);

		assert.match(render({ status: 'running', startedAt: 1 }), /Counting chapters/);

		const done = render({ status: 'completed', total: 10, processed: 10, finishedAt: 1 });
		assert.match(done, /processed 10/);
		assert.doesNotMatch(done, />Cancel</);

		assert.match(render({ status: 'failed', finishedAt: 1, error: 'disk full' }), /disk full/);

		const errorQc = new QueryClient({ defaultOptions: { queries: { retryOnMount: false } } });
		errorQc.getQueryCache().build(errorQc, { queryKey: qk.chapterCacheReconcile }).setState({
			status: 'error',
			error: new Error('offline'),
			errorUpdatedAt: Date.now()
		});
		assert.match(
			renderToStaticMarkup(
				createElement(QueryClientProvider, { client: errorQc }, createElement(ChapterCacheReconcile))
			),
			/Could not load cache reconciliation status/
		);
	} finally {
		await vite.close();
	}
});

test('a recount that finishes before POST returns still refreshes chapter cache stats', async () => {
	const vite = await createServer({
		root: fileURLToPath(new URL('../', import.meta.url)),
		configFile: false,
		logLevel: 'silent',
		appType: 'custom',
		server: { middlewareMode: true }
	});
	const originalFetch = globalThis.fetch;
	try {
		const { qk, useStartChapterCacheReconcile } = await vite.ssrLoadModule('/src/api/hooks.ts');
		const startMutation = (response: object) => {
			const qc = new QueryClient();
			qc.setQueryData(qk.chapterCache, { usedBytes: 999999 });
			globalThis.fetch = async () => new Response(JSON.stringify(response), {
				status: 200,
				headers: { 'Content-Type': 'application/json' }
			});
			let start: ReturnType<typeof useStartChapterCacheReconcile> | undefined;
			const Probe = () => {
				start = useStartChapterCacheReconcile();
				return null;
			};
			renderToStaticMarkup(
				createElement(QueryClientProvider, { client: qc }, createElement(Probe))
			);
			return start!.mutateAsync().then(() => qc);
		};

		const done = await startMutation({ ...idle, status: 'completed', total: 1, processed: 1, startedAt: 1, finishedAt: 2 });
		assert.equal(done.getQueryCache().find({ queryKey: qk.chapterCache })?.state.isInvalidated, true);

		const running = await startMutation({ ...idle, status: 'running', startedAt: 1 });
		assert.equal(running.getQueryCache().find({ queryKey: qk.chapterCache })?.state.isInvalidated, false);
	} finally {
		globalThis.fetch = originalFetch;
		await vite.close();
	}
});
