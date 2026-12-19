/* Shared helpers for the GNOME extension's GitHub-release update check.
 * No gi imports, so `node --test` can exercise the parsing and version logic
 * without a shell running. Network and installation live in extension.js. */

export const RELEASES_API = 'https://api.github.com/repos/E4crypt3d/netr/releases/latest';

/// How often the background check runs, in seconds.
export const UPDATE_CHECK_INTERVAL_SECS = 24 * 60 * 60;

/// Parse `1.2.3` or `v1.2.3` into numeric components; null when malformed.
export function parseVersion(text) {
    if (typeof text !== 'string')
        return null;
    let core = text.trim();
    if (core[0] === 'v' || core[0] === 'V')
        core = core.slice(1);
    core = core.split(/[-+]/)[0];
    if (!core)
        return null;
    const parts = [];
    for (const part of core.split('.')) {
        if (!/^\d+$/.test(part))
            return null;
        parts.push(Number(part));
    }
    return parts;
}

/// Compare two versions numerically (1.10 > 1.9), padding trailing zeros.
export function compareVersions(a, b) {
    const left = parseVersion(a);
    const right = parseVersion(b);
    if (!left || !right)
        return null;
    const width = Math.max(left.length, right.length);
    for (let i = 0; i < width; i++) {
        const x = left[i] ?? 0;
        const y = right[i] ?? 0;
        if (x !== y)
            return x > y ? 1 : -1;
    }
    return 0;
}

export function isNewer(candidate, current) {
    return compareVersions(candidate, current) > 0;
}

/// Whether the background check is due. A missing timestamp, a day elapsed,
/// or a timestamp far in the future (the clock was set back) all make it due;
/// a bogus far-future timestamp cannot stall updates forever.
export function checkDue(nowSecs, lastCheck, intervalSecs = UPDATE_CHECK_INTERVAL_SECS) {
    if (!Number.isFinite(nowSecs) || !Number.isFinite(lastCheck) ||
        lastCheck <= 0 || intervalSecs <= 0)
        return true;
    if (lastCheck > nowSecs + 300)
        return true;
    return nowSecs - lastCheck >= intervalSecs;
}

/// Extract `tag_name` from a GitHub release JSON body, or null.
export function releaseTag(body) {
    try {
        const data = JSON.parse(body);
        if (typeof data?.tag_name !== 'string')
            return null;
        const tag = data.tag_name.trim();
        if (!parseVersion(tag))
            return null;
        // Keep tags URL-safe: only the version and optional pre-release or
        // build suffix are accepted, never slashes or whitespace.
        if (!/^[vV]?\d+(?:\.\d+)+(?:[-+][0-9A-Za-z.-]+)?$/.test(tag))
            return null;
        return tag;
    } catch {
        return null;
    }
}

/// Release asset URL for the shell extension bundle.
export function bundleUrl(tag) {
    return `https://github.com/E4crypt3d/netr/releases/download/${tag}/netr@e4crypt3d.github.io.shell-extension.zip`;
}
