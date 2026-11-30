import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { createServer } from 'vite';

test('backup upload previews through the server dry run and accepts gzip and legacy JSON', async (context) => {
	const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
	Object.defineProperty(globalThis, 'navigator', {
		configurable: true,
		value: { language: 'en-US' }
	});
	const vite = await createServer({
		root: fileURLToPath(new URL('../', import.meta.url)),
		configFile: false,
		logLevel: 'silent',
		appType: 'custom',
		server: { middlewareMode: true }
	});
	context.after(async () => {
		await vite.close();
		if (originalNavigator) Object.defineProperty(globalThis, 'navigator', originalNavigator);
		else Reflect.deleteProperty(globalThis, 'navigator');
	});

	const { backupPreviewFromReport, describeBackupError } = await vite.ssrLoadModule('/src/lib/backupUpload.ts');
	const { ApiError } = await vite.ssrLoadModule('/src/api/client.ts');
	const i18n = (await vite.ssrLoadModule('/src/i18n')).default;
	const t = i18n.getFixedT('en');

	const file = new File([new Uint8Array([0x1f, 0x8b])], 'sumidoku-backup-20260101.json.gz');
	const preview = backupPreviewFromReport(file, {
		version: 1,
		createdAt: 1_700_000_000,
		dryRun: true,
		restored: { library: 12, categories: 3, progress: 40, settings: 9, sourceSettings: 4 },
		warnings: []
	});
	assert.equal(preview.file, file);
	assert.equal(preview.createdAt, 1_700_000_000);
	assert.deepEqual(preview.counts, { library: 12, categories: 3, progress: 40, settings: 9, sourceSettings: 4 });

	const undated = backupPreviewFromReport(file, {
		version: 1,
		createdAt: 0,
		dryRun: true,
		restored: { library: 0, categories: 0, progress: 0, settings: 0, sourceSettings: 0 },
		warnings: []
	});
	assert.equal(undated.createdAt, null);

	assert.equal(
		describeBackupError(new ApiError(400, 'bad_request', 'unsupported backup version: 2 at line 1 column 14'), t),
		'Unsupported backup version: 2'
	);
	assert.equal(
		describeBackupError(new ApiError(400, 'bad_request', 'missing backup version at line 1 column 16'), t),
		'Unsupported backup version: Missing'
	);
	assert.equal(
		describeBackupError(new ApiError(400, 'bad_request', 'invalid backup document: unexpected end of file'), t),
		'The file is not a valid Sumidoku backup (.json.gz or .json)'
	);
	assert.equal(
		describeBackupError(new ApiError(413, 'payload_too_large', 'backup exceeds the limit'), t),
		'The backup file exceeds the size limit'
	);
	assert.equal(describeBackupError(new ApiError(0, 'network', 'offline'), t), 'offline');

	const page = readFileSync(new URL('../src/pages/SettingsPage.tsx', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
	assert.ok(page.includes('accept="application/json,application/gzip,.json,.json.gz"'));
	assert.ok(!page.includes('invalidBackupJson'), 'upload preview must not parse the backup in the browser');
});
