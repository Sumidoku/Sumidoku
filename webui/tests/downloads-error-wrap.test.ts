import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

test('download error text wraps inside the card instead of widening the page', () => {
	const css = readFileSync(new URL('../src/pages/downloads.css', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
	const rule = css.match(/\.downloads-item__error\s*\{([^}]*)\}/);
	assert.ok(rule, 'missing .downloads-item__error rule');
	assert.match(rule[1], /\boverflow-wrap:\s*anywhere;/);
});
