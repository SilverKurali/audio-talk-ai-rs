import test from 'node:test';
import assert from 'node:assert/strict';

import {
    handleRequest,
    isValidAssetName,
    isValidReleaseTag,
    parseAssetsFromSha256Sums,
    parseTagFromRedirectLocation,
} from '../src/index.js';

const mockCtx = { waitUntil() {} };

test('validation rejects path traversal and arbitrary proxy targets', () => {
    assert.equal(isValidReleaseTag('v0.4.1'), true);
    assert.equal(isValidReleaseTag('v0.5.0-rc.1'), true);
    assert.equal(isValidReleaseTag('../evil'), false);
    assert.equal(isValidReleaseTag('latest'), false);

    assert.equal(isValidAssetName('koe-0.4.1-1.fc45.x86_64.rpm'), true);
    assert.equal(isValidAssetName('SHA256SUMS.txt'), true);
    assert.equal(isValidAssetName('SHA256SUMS.txt.sig'), true);
    assert.equal(isValidAssetName('../etc/passwd'), false);
    assert.equal(isValidAssetName('malware.sh'), false);
    assert.equal(isValidAssetName('other-0.4.1.rpm'), false);
});

test('GET /health returns ok json', async () => {
    const resp = await handleRequest(new Request('https://koe-update.silverkurali.top/health'), {}, mockCtx, {
        cache: null,
    });
    assert.equal(resp.status, 200);
    const body = await resp.json();
    assert.deepEqual(body, { ok: true, service: 'koe-update' });
});

test('GET /api/latest transforms GitHub API release cleanly', async () => {
    const fakeFetch = async (url) => {
        assert.match(String(url), /api\.github\.com\/repos\/SilverKurali\/koe\/releases\/latest$/);
        return new Response(
            JSON.stringify({
                tag_name: 'v0.4.1',
                published_at: '2027-01-03T10:00:00Z',
                body: 'Release notes here',
                html_url: 'https://github.com/SilverKurali/koe/releases/tag/v0.4.1',
                assets: [
                    { name: 'koe-0.4.1-1.fc45.x86_64.rpm', size: 5123456 },
                    { name: 'SHA256SUMS.txt', size: 200 },
                    { name: 'SHA256SUMS.txt.sig', size: 64 },
                    { name: 'ignored-file.tar.gz', size: 100 },
                ],
            }),
            { status: 200, headers: { 'content-type': 'application/json' } }
        );
    };

    const resp = await handleRequest(
        new Request('https://koe-update.silverkurali.top/api/latest'),
        {},
        mockCtx,
        { fetch: fakeFetch, cache: null }
    );
    assert.equal(resp.status, 200);
    const data = await resp.json();
    assert.equal(data.version, '0.4.1');
    assert.equal(data.tag, 'v0.4.1');
    assert.equal(data.sha256sums_path, '/download/v0.4.1/SHA256SUMS.txt');
    assert.equal(data.sha256sums_sig_path, '/download/v0.4.1/SHA256SUMS.txt.sig');
    assert.equal(data.assets.length, 1);
    assert.equal(data.assets[0].name, 'koe-0.4.1-1.fc45.x86_64.rpm');
    assert.equal(data.assets[0].download_path, '/download/v0.4.1/koe-0.4.1-1.fc45.x86_64.rpm');
});

test('GET /api/latest falls back to github.com redirect + SHA256SUMS on API 403/429 rate limit', async () => {
    const fakeFetch = async (url, init = {}) => {
        const s = String(url);
        if (s.includes('api.github.com')) {
            return new Response('rate limit exceeded', { status: 403 });
        }
        if (s.endsWith('/releases/latest')) {
            assert.equal(init.redirect, 'manual');
            return new Response(null, {
                status: 302,
                headers: { location: 'https://github.com/SilverKurali/koe/releases/tag/v0.4.2' },
            });
        }
        if (s.endsWith('/SHA256SUMS.txt')) {
            return new Response(
                `${'a'.repeat(64)}  koe-0.4.2-1.fc45.x86_64.rpm\n${'b'.repeat(64)}  koe-0.4.2-1.fc44.aarch64.rpm\n`,
                { status: 200 }
            );
        }
        if (s.endsWith('/SHA256SUMS.txt.sig')) {
            return new Response(null, { status: 200 });
        }
        throw new Error(`unexpected url: ${s}`);
    };

    const resp = await handleRequest(
        new Request('https://koe-update.silverkurali.workers.dev/api/latest'),
        {},
        mockCtx,
        { fetch: fakeFetch, cache: null }
    );
    assert.equal(resp.status, 200);
    const data = await resp.json();
    assert.equal(data.version, '0.4.2');
    assert.equal(data.sha256sums_path, '/download/v0.4.2/SHA256SUMS.txt');
    assert.equal(data.sha256sums_sig_path, '/download/v0.4.2/SHA256SUMS.txt.sig');
    assert.equal(data.assets.length, 2);
});

test('GET /api/latest returns null version on 404 (no releases published yet)', async () => {
    const fakeFetch = async () => new Response('Not Found', { status: 404 });
    const resp = await handleRequest(
        new Request('https://koe-update.silverkurali.workers.dev/api/latest'),
        {},
        mockCtx,
        { fetch: fakeFetch, cache: null }
    );
    assert.equal(resp.status, 200);
    const data = await resp.json();
    assert.equal(data.version, null);
    assert.deepEqual(data.assets, []);
});

test('GET /download rejects invalid assets and streams valid RPM with Range forwarding', async () => {
    const badResp = await handleRequest(
        new Request('https://koe-update.silverkurali.workers.dev/download/v0.4.1/evil.sh'),
        {},
        mockCtx,
        { cache: null }
    );
    assert.equal(badResp.status, 400);

    let capturedHeaders = null;
    const fakeFetch = async (url, init) => {
        assert.equal(
            String(url),
            'https://github.com/SilverKurali/koe/releases/download/v0.4.1/koe-0.4.1-1.fc45.x86_64.rpm'
        );
        capturedHeaders = init.headers;
        return new Response('rpm-stream-chunk', {
            status: 206,
            headers: {
                'content-length': '16',
                'content-range': 'bytes 0-15/100',
                'accept-ranges': 'bytes',
            },
        });
    };

    const okResp = await handleRequest(
        new Request(
            'https://koe-update.silverkurali.workers.dev/download/v0.4.1/koe-0.4.1-1.fc45.x86_64.rpm',
            { headers: { range: 'bytes=0-15' } }
        ),
        {},
        mockCtx,
        { fetch: fakeFetch, cache: null }
    );
    assert.equal(okResp.status, 206);
    assert.equal(capturedHeaders.range, 'bytes=0-15');
    assert.equal(okResp.headers.get('content-range'), 'bytes 0-15/100');
    assert.equal(await okResp.text(), 'rpm-stream-chunk');
});

test('redirect and sha256sums parsers handle edge cases safely', () => {
    assert.equal(
        parseTagFromRedirectLocation('https://github.com/SilverKurali/koe/releases/tag/v1.2.3'),
        'v1.2.3'
    );
    assert.equal(parseTagFromRedirectLocation('https://github.com/SilverKurali/koe/releases'), null);
    assert.deepEqual(parseAssetsFromSha256Sums('not-a-hash  koe-0.4.0.rpm', 'v0.4.0'), []);
});

test('GET /download returns 400 on malformed percent-encoding instead of crashing with URIError', async () => {
    const resp = await handleRequest(
        new Request('https://koe-update.silverkurali.workers.dev/download/%E0%A4%A/koe-0.4.1-1.fc45.x86_64.rpm'),
        {},
        mockCtx,
        { cache: null }
    );
    assert.equal(resp.status, 400);
});
