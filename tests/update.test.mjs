/* Tests for update.js: the version parsing and release-tag helpers used by the
 * GNOME extension's background/manual GitHub update check. */

import test from 'node:test';
import assert from 'node:assert/strict';
import {
    bundleUrl,
    checkDue,
    compareVersions,
    isNewer,
    parseVersion,
    releaseTag,
    UPDATE_CHECK_INTERVAL_SECS,
} from '../gnome/netr@e4crypt3d.github.io/update.js';

test('versions compare numerically, not lexically', () => {
    assert.equal(compareVersions('v1.10.0', '1.9.9'), 1);
    assert.equal(compareVersions('0.4.0', '0.3.9'), 1);
    assert.equal(compareVersions('0.4.0', '0.4.0'), 0);
    assert.equal(compareVersions('v0.4.0', '0.4.1'), -1);
    assert.equal(compareVersions('v1.2', '1.2.0'), 0);
    assert.ok(isNewer('v0.4.0', '0.3.2'));
    assert.ok(!isNewer('0.4.0', '0.4.0'));
});

test('malformed versions are rejected rather than guessed', () => {
    assert.equal(parseVersion('nightly'), null);
    assert.equal(parseVersion('1.2.x'), null);
    assert.equal(parseVersion(null), null);
    assert.equal(compareVersions('1.2', 'nope'), null);
    assert.ok(!isNewer('nope', '0.4.0'));
    assert.ok(!isNewer('v0.4.0', 'nope'));
});

test('release JSON tag is extracted and validated', () => {
    const json = JSON.stringify({tag_name: 'v0.4.0', name: 'Release 0.4.0'});
    assert.equal(releaseTag(json), 'v0.4.0');
    assert.equal(releaseTag('{"tag_name":"0.4.0"}'), '0.4.0');
    assert.equal(releaseTag('{"tag_name":"0.4.0-rc1"}'), '0.4.0-rc1');
    assert.equal(releaseTag('{"title":"no tag"}'), null);
    assert.equal(releaseTag('{"tag_name":"not-a-version"}'), null);
    assert.equal(releaseTag('{"tag_name":"0.4.0/../evil"}'), null);
    assert.equal(releaseTag('{"tag_name":123}'), null);
    assert.equal(releaseTag('not json'), null);
});

test('update schedule is due first, daily, and after clock skew', () => {
    const day = UPDATE_CHECK_INTERVAL_SECS;
    assert.ok(checkDue(1_000_000, 0, day));
    assert.ok(!checkDue(1_000_000, 999_000, day));
    assert.ok(checkDue(1_000_000 + day, 1_000_000, day));
    assert.ok(checkDue(1_000_000, 5_000_000, day));
    assert.ok(!checkDue(1_000_000, 1_000_001, day));
    assert.ok(checkDue(NaN, 1_000, day));
});

test('bundle URL points at the Netr release asset', () => {
    assert.equal(
        bundleUrl('v0.4.0'),
        'https://github.com/E4crypt3d/netr/releases/download/v0.4.0/netr@e4crypt3d.github.io.shell-extension.zip'
    );
});
