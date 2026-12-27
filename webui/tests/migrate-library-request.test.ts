import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { MemoryRouter } from 'react-router-dom';
import { createServer } from 'vite';

test('migration does not request a library before a source is chosen', async () => {
	const vite = await createServer({
		root: fileURLToPath(new URL('../', import.meta.url)),
		configFile: false,
		logLevel: 'silent',
		appType: 'custom',
		server: { middlewareMode: true }
	});
	const qc = new QueryClient();
	try {
		await vite.ssrLoadModule('/src/i18n');
		const { default: MigratePage } = await vite.ssrLoadModule('/src/pages/migrate/MigratePage.tsx');
		renderToStaticMarkup(
			createElement(QueryClientProvider, { client: qc }, createElement(MemoryRouter, null, createElement(MigratePage)))
		);
		const library = qc.getQueryCache().findAll({ queryKey: ['library'] });
		assert.equal(library.length, 1);
		assert.equal(library[0].options.enabled, false);
	} finally {
		qc.clear();
		await vite.close();
	}
});
