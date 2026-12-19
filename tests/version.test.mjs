/* The version is written by hand in more than one place, so this keeps the
 * copies honest. package.json is what `npm test` reads, the three version.json
 * files drive the release workflow, metadata.json carries the GNOME version,
 * both Cargo manifests/lockfiles drive the native binaries, and netr.rc is
 * what Windows Explorer shows. */

import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const read = (name) => readFileSync(join(root, name), 'utf8');

const version = () => JSON.parse(read('package.json')).version;

test('package.json, metadata.json, version JSON files, Cargo and netr.rc agree on the version', () => {
    const pkg = version();
    assert.match(pkg, /^\d+\.\d+\.\d+$/);

    const metadata = JSON.parse(read('gnome/netr@e4crypt3d.github.io/metadata.json'));
    assert.equal(metadata['version-name'], pkg, 'metadata.json version-name');

    for (const file of [
        'gnome/version.json',
        'windows/version.json',
        'macos/version.json',
    ]) {
        assert.equal(JSON.parse(read(file)).version, pkg, file);
    }

    for (const manifest of ['windows/Cargo.toml', 'macos/Cargo.toml']) {
        const cargo = read(manifest).match(/^version = "(.*)"/m);
        assert.ok(cargo, `${manifest} has no version line`);
        assert.equal(cargo[1], pkg, manifest);
    }

    for (const [lock, crate] of [
        ['windows/Cargo.lock', 'netr'],
        ['macos/Cargo.lock', 'netr-macos'],
    ]) {
        const entry = read(lock).match(
            new RegExp(`name = "${crate}"\\nversion = "([^"]+)"`)
        );
        assert.ok(entry, `${lock} has no ${crate} version`);
        assert.equal(entry[1], pkg, lock);
    }

    const rc = read('windows/netr.rc');
    const dotted = `${pkg}.0`;
    const comma = `${pkg.replaceAll('.', ',')},0`;
    assert.ok(rc.includes(`FILEVERSION ${comma}`), 'netr.rc FILEVERSION');
    assert.ok(rc.includes(`PRODUCTVERSION ${comma}`), 'netr.rc PRODUCTVERSION');
    assert.ok(rc.includes(`VALUE "FileVersion", "${dotted}"`), 'netr.rc FileVersion');
    assert.ok(rc.includes(`VALUE "ProductVersion", "${dotted}"`), 'netr.rc ProductVersion');

    const cask = read('packaging/homebrew/netr.rb').match(/^\s*version "([^"]+)"/m);
    assert.ok(cask, 'Homebrew cask has no version line');
    assert.equal(cask[1], pkg, 'packaging/homebrew/netr.rb');
});
