const DEFAULT_REPO = 'SilverKurali/koe';
const CACHE_TTL_SECONDS = 300;
const EMPTY_RELEASE_TTL_SECONDS = 60;
const USER_AGENT = 'koe-update-worker/1.0 (+https://github.com/SilverKurali/koe)';

const TAG_PATTERN = /^v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;
const ASSET_PATTERN = /^(?:koe-[0-9A-Za-z._-]+\.rpm|SHA256SUMS\.txt(?:\.sig)?)$/;

export function isValidReleaseTag(tag) {
    return typeof tag === 'string' && TAG_PATTERN.test(tag);
}

export function isValidAssetName(asset) {
    return typeof asset === 'string' && ASSET_PATTERN.test(asset);
}

export function parseTagFromRedirectLocation(location) {
    if (typeof location !== 'string' || !location.trim())
        return null;
    const match = location.match(/\/releases\/tag\/([^/?#]+)$/);
    if (!match)
        return null;
    const tag = decodeURIComponent(match[1]);
    return isValidReleaseTag(tag) ? tag : null;
}

export function parseAssetsFromSha256Sums(sumsText, tag) {
    if (typeof sumsText !== 'string' || !isValidReleaseTag(tag))
        return [];
    const assets = [];
    const seen = new Set();
    for (const rawLine of sumsText.split(/\r?\n/)) {
        const line = rawLine.trim();
        if (!line)
            continue;
        const match = line.match(/^[0-9a-fA-F]{64}\s+\*?(.+)$/);
        if (!match)
            continue;
        const name = match[1].trim();
        if (!name.endsWith('.rpm') || !isValidAssetName(name) || seen.has(name))
            continue;
        seen.add(name);
        assets.push({
            name,
            size: 0,
            download_path: `/download/${encodeURIComponent(tag)}/${encodeURIComponent(name)}`,
        });
    }
    return assets;
}

export function buildLatestPayloadFromApiRelease(release, repo) {
    const tag = typeof release?.tag_name === 'string' ? release.tag_name.trim() : '';
    if (!isValidReleaseTag(tag))
        return null;
    const version = tag.startsWith('v') ? tag.slice(1) : tag;
    const rawAssets = Array.isArray(release.assets) ? release.assets : [];

    let hasSums = false;
    let hasSig = false;
    const rpmAssets = [];

    for (const asset of rawAssets) {
        const name = typeof asset?.name === 'string' ? asset.name : '';
        if (name === 'SHA256SUMS.txt') {
            hasSums = true;
            continue;
        }
        if (name === 'SHA256SUMS.txt.sig') {
            hasSig = true;
            continue;
        }
        if (name.endsWith('.rpm') && isValidAssetName(name)) {
            rpmAssets.push({
                name,
                size: Number.isFinite(asset.size) ? Number(asset.size) : 0,
                download_path: `/download/${encodeURIComponent(tag)}/${encodeURIComponent(name)}`,
            });
        }
    }

    return {
        version,
        tag,
        published_at: typeof release.published_at === 'string' ? release.published_at : '',
        notes: typeof release.body === 'string' ? release.body : '',
        html_url:
            typeof release.html_url === 'string' && release.html_url.startsWith('https://')
                ? release.html_url
                : `https://github.com/${repo}/releases/tag/${encodeURIComponent(tag)}`,
        sha256sums_path: hasSums ? `/download/${encodeURIComponent(tag)}/SHA256SUMS.txt` : null,
        sha256sums_sig_path: hasSig
            ? `/download/${encodeURIComponent(tag)}/SHA256SUMS.txt.sig`
            : null,
        assets: rpmAssets,
    };
}

function jsonResponse(data, status = 200, extraHeaders = {}) {
    return new Response(JSON.stringify(data), {
        status,
        headers: {
            'content-type': 'application/json; charset=utf-8',
            'x-content-type-options': 'nosniff',
            ...extraHeaders,
        },
    });
}

async function fetchLatestViaWebRedirect(repo, fetchImpl) {
    const latestUrl = `https://github.com/${repo}/releases/latest`;
    const redirectResp = await fetchImpl(latestUrl, {
        method: 'GET',
        redirect: 'manual',
        headers: { 'user-agent': USER_AGENT },
    });

    if (redirectResp.status === 404)
        return { version: null, tag: null, assets: [] };

    const location = redirectResp.headers.get('location') || '';
    const tag = parseTagFromRedirectLocation(location);
    if (!tag) {
        throw new Error(`Unable to resolve latest release tag from redirect (${redirectResp.status})`);
    }

    const version = tag.startsWith('v') ? tag.slice(1) : tag;
    const sumsUrl = `https://github.com/${repo}/releases/download/${encodeURIComponent(tag)}/SHA256SUMS.txt`;
    const sigUrl = `https://github.com/${repo}/releases/download/${encodeURIComponent(tag)}/SHA256SUMS.txt.sig`;

    const [sumsResp, sigResp] = await Promise.all([
        fetchImpl(sumsUrl, { headers: { 'user-agent': USER_AGENT } }),
        fetchImpl(sigUrl, { method: 'HEAD', headers: { 'user-agent': USER_AGENT } }).catch(
            () => null
        ),
    ]);

    const sumsText = sumsResp.ok ? await sumsResp.text() : '';
    const assets = parseAssetsFromSha256Sums(sumsText, tag);
    const hasSig = Boolean(sigResp && sigResp.ok);

    return {
        version,
        tag,
        published_at: '',
        notes: '',
        html_url: `https://github.com/${repo}/releases/tag/${encodeURIComponent(tag)}`,
        sha256sums_path: sumsResp.ok
            ? `/download/${encodeURIComponent(tag)}/SHA256SUMS.txt`
            : null,
        sha256sums_sig_path: hasSig
            ? `/download/${encodeURIComponent(tag)}/SHA256SUMS.txt.sig`
            : null,
        assets,
    };
}

async function handleLatest(request, env, ctx, fetchImpl, cacheStorage) {
    const repo = (env && env.GITHUB_REPO) || DEFAULT_REPO;
    const cacheKey = new Request(new URL('/api/latest', request.url).toString(), { method: 'GET' });

    if (cacheStorage) {
        const cached = await cacheStorage.match(cacheKey);
        if (cached)
            return cached;
    }

    const apiHeaders = {
        'user-agent': USER_AGENT,
        accept: 'application/vnd.github+json',
        'x-github-api-version': '2022-11-28',
    };
    if (env && env.GITHUB_TOKEN)
        apiHeaders.authorization = `Bearer ${env.GITHUB_TOKEN}`;

    let payload = null;
    let cacheSeconds = CACHE_TTL_SECONDS;

    const apiResp = await fetchImpl(`https://api.github.com/repos/${repo}/releases/latest`, {
        headers: apiHeaders,
    });

    if (apiResp.ok) {
        const releaseJson = await apiResp.json();
        payload = buildLatestPayloadFromApiRelease(releaseJson, repo);
    } else if (apiResp.status === 404) {
        payload = { version: null, tag: null, assets: [] };
        cacheSeconds = EMPTY_RELEASE_TTL_SECONDS;
    } else if (apiResp.status === 403 || apiResp.status === 429) {
        // Shared Worker egress IP hit GitHub anonymous API rate limit; fall back to
        // non-rate-limited github.com redirect + SHA256SUMS.txt parsing.
        payload = await fetchLatestViaWebRedirect(repo, fetchImpl);
        if (!payload.version)
            cacheSeconds = EMPTY_RELEASE_TTL_SECONDS;
    } else {
        return jsonResponse(
            { error: `upstream GitHub API error (${apiResp.status})` },
            502,
            { 'cache-control': 'no-store' }
        );
    }

    if (!payload) {
        return jsonResponse(
            { error: 'invalid upstream release metadata' },
            502,
            { 'cache-control': 'no-store' }
        );
    }

    const response = jsonResponse(payload, 200, {
        'cache-control': `public, max-age=${cacheSeconds}, stale-while-revalidate=${cacheSeconds * 2}`,
    });

    if (cacheStorage && ctx && typeof ctx.waitUntil === 'function')
        ctx.waitUntil(cacheStorage.put(cacheKey, response.clone()));

    return response;
}

async function handleDownload(request, env, tag, asset, fetchImpl) {
    if (!isValidReleaseTag(tag) || !isValidAssetName(asset)) {
        return jsonResponse(
            { error: 'invalid release tag or asset name' },
            400,
            { 'cache-control': 'no-store' }
        );
    }

    const repo = (env && env.GITHUB_REPO) || DEFAULT_REPO;
    const upstreamUrl = `https://github.com/${repo}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(asset)}`;

    const forwardHeaders = { 'user-agent': USER_AGENT };
    const rangeHeader = request.headers.get('range');
    if (rangeHeader)
        forwardHeaders.range = rangeHeader;

    const upstream = await fetchImpl(upstreamUrl, {
        method: request.method === 'HEAD' ? 'HEAD' : 'GET',
        redirect: 'follow',
        headers: forwardHeaders,
    });

    if (!upstream.ok && upstream.status !== 206) {
        return jsonResponse(
            { error: `upstream asset unavailable (${upstream.status})` },
            upstream.status === 404 ? 404 : 502,
            { 'cache-control': 'no-store' }
        );
    }

    const headers = new Headers();
    headers.set('x-content-type-options', 'nosniff');
    headers.set('cache-control', 'public, max-age=3600');
    for (const key of [
        'content-type',
        'content-length',
        'content-range',
        'accept-ranges',
        'etag',
        'last-modified',
    ]) {
        const val = upstream.headers.get(key);
        if (val)
            headers.set(key, val);
    }
    if (!headers.has('content-type')) {
        headers.set(
            'content-type',
            asset.endsWith('.txt') ? 'text/plain; charset=utf-8' : 'application/octet-stream'
        );
    }
    headers.set('content-disposition', `attachment; filename="${asset}"`);

    return new Response(request.method === 'HEAD' ? null : upstream.body, {
        status: upstream.status,
        headers,
    });
}

export async function handleRequest(request, env, ctx, deps = {}) {
    const fetchImpl = deps.fetch || globalThis.fetch.bind(globalThis);
    const cacheStorage =
        deps.cache !== undefined
            ? deps.cache
            : typeof caches !== 'undefined' && caches.default
                ? caches.default
                : null;

    if (request.method !== 'GET' && request.method !== 'HEAD') {
        return jsonResponse({ error: 'method not allowed' }, 405, { allow: 'GET, HEAD' });
    }

    const url = new URL(request.url);
    const pathname = url.pathname;

    if (pathname === '/health') {
        return jsonResponse(
            { ok: true, service: 'koe-update' },
            200,
            { 'cache-control': 'no-store' }
        );
    }

    if (pathname === '/api/latest') {
        try {
            return await handleLatest(request, env, ctx, fetchImpl, cacheStorage);
        } catch (err) {
            console.error(JSON.stringify({ event: 'latest_error', error: String(err) }));
            return jsonResponse(
                { error: 'failed to fetch latest release' },
                502,
                { 'cache-control': 'no-store' }
            );
        }
    }

    const downloadMatch = pathname.match(/^\/download\/([^/]+)\/([^/]+)$/);
    if (downloadMatch) {
        let tag;
        let asset;
        try {
            tag = decodeURIComponent(downloadMatch[1]);
            asset = decodeURIComponent(downloadMatch[2]);
        } catch {
            return jsonResponse(
                { error: 'malformed percent-encoding in release path' },
                400,
                { 'cache-control': 'no-store' }
            );
        }
        try {
            return await handleDownload(request, env, tag, asset, fetchImpl);
        } catch (err) {
            console.error(JSON.stringify({ event: 'download_error', tag, asset, error: String(err) }));
            return jsonResponse(
                { error: 'failed to proxy release asset' },
                502,
                { 'cache-control': 'no-store' }
            );
        }
    }

    return jsonResponse({ error: 'not found' }, 404, { 'cache-control': 'no-store' });
}

export default {
    async fetch(request, env, ctx) {
        return handleRequest(request, env, ctx);
    },
};
