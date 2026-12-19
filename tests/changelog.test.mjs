/* CHANGELOG.md is what a person reads; keep an entry for the shipping
 * version and the one-time upgrade note for pre-updater builds. */

import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const read = (name) => readFileSync(join(root, name), 'utf8');
const version = () => JSON.parse(read('package.json')).version;

test('the changelog has an entry for the current version', () => {
    const pkg = version();
    const heading = new RegExp(`^## ${pkg.replaceAll('.', '\\.')}(\\s|$)`, 'm');
    assert.match(read('CHANGELOG.md'), heading);
});

test('the changelog documents the one-time upgrade for pre-updater builds', () => {
    const pkg = version();
    const changelog = read('CHANGELOG.md');
    const marker = changelog.indexOf(`## ${pkg}`);
    assert.ok(marker >= 0);
    const section = changelog.slice(marker);
    assert.match(section, /older than|before|pre-updater|no updater|once manually/i);
});
