import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';

function installMockEventSource(t) {
	const original = Object.getOwnPropertyDescriptor(globalThis, 'EventSource');
	const instances = [];

	class MockEventSource {
		constructor(url) {
			this.url = url;
			this.listeners = new Map();
			this.closed = false;
			this.onopen = null;
			this.onerror = null;
			instances.push(this);
		}

		addEventListener(name, handler) {
			let handlers = this.listeners.get(name);
			if (!handlers) {
				handlers = new Set();
				this.listeners.set(name, handlers);
			}
			handlers.add(handler);
		}

		close() {
			this.closed = true;
		}
	}

	globalThis.EventSource = MockEventSource;
	t.after(() => {
		if (original) Object.defineProperty(globalThis, 'EventSource', original);
		else delete globalThis.EventSource;
	});
	return instances;
}

async function makeVite() {
	return createServer({
		root: fileURLToPath(new URL('../', import.meta.url)),
		configFile: false,
		logLevel: 'silent',
		appType: 'custom',
		server: { middlewareMode: true }
	});
}

test('a new allowed lease within 1000 ms keeps the one EventSource open', async (t) => {
	const instances = installMockEventSource(t);
	const vite = await makeVite();
	try {
		const { sse, acquireSseConnection } = await vite.ssrLoadModule('/src/api/sse.ts');
		t.mock.timers.enable({ apis: ['setTimeout'] });
		const release = acquireSseConnection(true);
		const source = instances[0];
		assert.ok(source);
		assert.equal(instances.length, 1);
		release();
		t.mock.timers.tick(999);
		assert.equal(source.closed, false);
		const next = acquireSseConnection(true);
		t.mock.timers.tick(1000);
		assert.equal(instances.length, 1);
		assert.equal(source.closed, false);
		sse.stop();
		next();
	} finally {
		t.mock.timers.reset();
		await vite.close();
	}
});

test('the last lease release closes the EventSource at 1000 ms', async (t) => {
	const instances = installMockEventSource(t);
	const vite = await makeVite();
	try {
		const { sse, acquireSseConnection } = await vite.ssrLoadModule('/src/api/sse.ts');
		t.mock.timers.enable({ apis: ['setTimeout'] });
		const first = acquireSseConnection(true);
		const source = instances[0];
		assert.ok(source);
		first();
		t.mock.timers.tick(500);
		const second = acquireSseConnection(true);
		second();
		assert.equal(instances.length, 1);
		t.mock.timers.tick(999);
		assert.equal(source.closed, false);
		t.mock.timers.tick(1);
		assert.equal(source.closed, true);
		sse.stop();
	} finally {
		t.mock.timers.reset();
		await vite.close();
	}
});

test('a lease that is not allowed closes the EventSource at once, including while a timer waits', async (t) => {
	const instances = installMockEventSource(t);
	const vite = await makeVite();
	try {
		const { sse, acquireSseConnection } = await vite.ssrLoadModule('/src/api/sse.ts');
		t.mock.timers.enable({ apis: ['setTimeout'] });
		const allowed = acquireSseConnection(true);
		const disabled = acquireSseConnection(false);
		const source = instances[0];
		assert.ok(source);
		assert.equal(source.closed, false);
		allowed();
		assert.equal(source.closed, true);
		disabled();

		const held = acquireSseConnection(true);
		const waiting = instances[1];
		assert.ok(waiting);
		assert.equal(waiting.closed, false);
		held();
		t.mock.timers.tick(500);
		assert.equal(waiting.closed, false);
		const lateDisabled = acquireSseConnection(false);
		assert.equal(waiting.closed, true);
		const reopened = acquireSseConnection(true);
		const live = instances[2];
		assert.ok(live);
		t.mock.timers.tick(1000);
		assert.equal(live.closed, false);
		sse.stop();
		reopened();
		lateDisabled();
	} finally {
		t.mock.timers.reset();
		await vite.close();
	}
});
