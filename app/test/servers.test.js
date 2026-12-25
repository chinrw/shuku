import assert from 'node:assert/strict';
import { test } from 'node:test';
import { BADGE_TONE_COUNT, bindServerContext, extractServerContext, fetchInfo, findServerByOrigin, isReaderPath, normalizeUrl, openTarget, openUrlTarget, parseStoredServers, rememberPage, sanitizeLastUrl, serverBadgeTone, upsert } from '../ui/servers.js';
import { forall } from './prop.js';

const server = (fields) => ({ id: 'a', name: '本子', url: 'http://nas:3002', token: null, lastUrl: null, ...fields });

test('normalizeUrl keeps only the origin and defaults to http', () => {
	assert.equal(normalizeUrl(' 192.168.1.10:3002/ '), 'http://192.168.1.10:3002');
	assert.equal(normalizeUrl('https://media.example.ts.net/a?b'), 'https://media.example.ts.net');
	assert.throws(() => normalizeUrl(''), /请填/);
	assert.throws(() => normalizeUrl('ftp://nas'), /http/);
	assert.throws(() => normalizeUrl('http://'), /格式/);
});

test('rememberPage records browse pages only and never stores reader paths', () => {
	const servers = [
		server({ lastUrl: 'http://nas:3002/s/4' }),
		server({ id: 'b', url: 'http://nas:3003', lastUrl: 'http://nas:3003/a/9/read?page=2' })
	];
	const { servers: next, current } = rememberPage(servers, 'http://nas:3003/?q=x');
	assert.equal(current, 'b');
	assert.equal(next[1].lastUrl, 'http://nas:3003/?q=x');
	assert.equal(next[0], servers[0]);
	assert.equal(servers[1].lastUrl, 'http://nas:3003/a/9/read?page=2');
	assert.deepEqual(rememberPage(servers, 'http://other/'), { servers, current: null });
	assert.deepEqual(rememberPage(servers, 'not a url'), { servers, current: null });

	// Reader paths preserve an existing browse lastUrl while updating current.
	const fromReader = rememberPage(servers, 'http://nas:3002/a/5/read?page=3');
	assert.equal(fromReader.current, 'a');
	assert.equal(fromReader.servers[0].lastUrl, 'http://nas:3002/s/4');

	// A legacy persisted reader lastUrl is cleared to null instead of preserved.
	const legacyCleaned = rememberPage(servers, 'http://nas:3003/a/12/read/');
	assert.equal(legacyCleaned.current, 'b');
	assert.equal(legacyCleaned.servers[1].lastUrl, null);
});

test('isReaderPath and sanitizeLastUrl filter reader, encoded reader, malformed, and cross-origin URLs', () => {
	assert.equal(isReaderPath('/a/5/read'), true);
	assert.equal(isReaderPath('/a/5/read/'), true);
	assert.equal(isReaderPath('/%61/8/r%65ad'), true);
	assert.equal(isReaderPath('/a/8/%72%65%61%64/'), true);
	assert.equal(isReaderPath('/%61/8/read%2F'), true);
	assert.equal(isReaderPath('/%zz'), false);
	assert.equal(isReaderPath('/a/5'), false);
	assert.equal(isReaderPath('/s/5'), false);
	assert.equal(isReaderPath('/'), false);

	assert.equal(sanitizeLastUrl('http://nas:3002/s/5?sort=date&_shuku_open=9#top&_shuku_server=a', 'http://nas:3002'), 'http://nas:3002/s/5?sort=date#top');
	assert.equal(sanitizeLastUrl('http://nas:3002/a/5/read?page=3', 'http://nas:3002'), null);
	assert.equal(sanitizeLastUrl('http://nas:3002/%61/8/r%65ad?p=2', 'http://nas:3002'), null);
	assert.equal(sanitizeLastUrl('http://nas:3002/%zz', 'http://nas:3002'), null);
	assert.equal(sanitizeLastUrl('http://evil/s/5', 'http://nas:3002'), null);
	assert.equal(sanitizeLastUrl('not a url', 'http://nas:3002'), null);
	assert.equal(sanitizeLastUrl(null, 'http://nas:3002'), null);

	// rememberPage also rejects encoded reader paths and malformed percent-encodings.
	const existing = [server({ lastUrl: 'http://nas:3002/s/4' })];
	assert.equal(rememberPage(existing, 'http://nas:3002/%61/8/r%65ad?p=2').servers[0].lastUrl, 'http://nas:3002/s/4');
	assert.equal(rememberPage(existing, 'http://nas:3002/%zz').servers[0].lastUrl, 'http://nas:3002/s/4');

	// openUrlTarget preserves an explicit same-origin reader URL (for offline return recovery)
	// without leaking foreign origins or malformed paths.
	const recovered = new URL(openUrlTarget(server({ token: 'tok' }), 'http://nas:3002/a/8/read?page=4&_shuku_open=9#_shuku_server=a', 55));
	assert.equal(recovered.pathname, '/login');
	assert.equal(recovered.searchParams.get('next'), '/a/8/read?page=4');
	assert.equal(recovered.searchParams.get('_shuku_open'), '55');
	assert.equal(recovered.hash, '#token=tok');
	assert.equal(openUrlTarget(server(), 'http://evil/a/8/read'), 'http://nas:3002/');
	assert.equal(openUrlTarget(server(), 'http://nas:3002/%zz'), 'http://nas:3002/');
});

test('openTarget resumes browse pages, sanitizes reader lastUrl, and hands the token over in the fragment', () => {
	assert.equal(openTarget(server()), 'http://nas:3002/');
	assert.equal(openTarget(server({ lastUrl: 'http://nas:3002/s/5?sort=date' })), 'http://nas:3002/s/5?sort=date');
	// Legacy reader lastUrl and foreign origins fall back to '/'.
	assert.equal(openTarget(server({ lastUrl: 'http://nas:3002/a/5/read?page=3' })), 'http://nas:3002/');
	assert.equal(openTarget(server({ lastUrl: 'http://evil/x' })), 'http://nas:3002/');
	const url = new URL(openTarget(server({ token: 'shuku_t', lastUrl: 'http://nas:3002/?q=a&p=2' })));
	assert.equal(url.pathname, '/login');
	assert.equal(url.searchParams.get('next'), '/?q=a&p=2');
	assert.equal(new URLSearchParams(url.hash.slice(1)).get('token'), 'shuku_t');
});

test('Android opens a fresh document without changing the saved route or leaking the token', () => {
	const entry = server({ lastUrl: 'http://nas:3002/s/5?sort=date#here' });
	const first = openTarget(entry, 100);
	assert.notEqual(first, openTarget(entry, 101));
	assert.equal(rememberPage([entry], first).servers[0].lastUrl, entry.lastUrl);
	const login = new URL(openTarget({ ...entry, token: 'device-secret' }, 100));
	assert.equal(login.searchParams.get('_shuku_open'), '100');
	assert.equal(login.searchParams.get('next'), '/s/5?sort=date#here');
	assert.equal(login.search.includes('device-secret'), false);
	assert.equal(login.hash, '#token=device-secret');
});

test('upsert replaces by id or appends', () => {
	const list = [server()];
	assert.deepEqual(upsert(list, server({ name: '新' })), [server({ name: '新' })]);
	assert.equal(upsert(list, server({ id: 'b' })).length, 2);
	assert.equal(list[0].name, '本子');
});

test('parseStoredServers recovers from corrupt JSON, non-arrays, and malformed entries', () => {
	assert.deepEqual(parseStoredServers(null), []);
	assert.deepEqual(parseStoredServers(''), []);
	assert.deepEqual(parseStoredServers('{not-json'), []);
	assert.deepEqual(parseStoredServers('null'), []);
	assert.deepEqual(parseStoredServers('{"id":"a"}'), []);
	assert.deepEqual(
		parseStoredServers(JSON.stringify([
			null,
			42,
			{ id: '', url: 'http://nas:3002' },
			{ id: 'bad-url', url: '' },
			{ id: 'ok', name: '  ', url: 'http://nas:3002', token: 123, lastUrl: 'http://nas:3002/a/1/read?page=2' },
			{ id: 'good', name: '主库', url: 'http://nas:3003', token: 'tok', lastUrl: 'http://nas:3003/s/5?_shuku_open=9' }
		])),
		[
			{ id: 'ok', name: 'http://nas:3002', url: 'http://nas:3002', token: null, lastUrl: null },
			{ id: 'good', name: '主库', url: 'http://nas:3003', token: 'tok', lastUrl: 'http://nas:3003/s/5' }
		]
	);
});

test('serverBadgeTone returns a deterministic in-range tone bucket', () => {
	for (const name of ['书库', '本子', '漫画', '同人', 'NAS', 'Home', '', '   ']) {
		const tone = serverBadgeTone(name);
		assert.equal(Number.isInteger(tone), true);
		assert.ok(tone >= 0 && tone < BADGE_TONE_COUNT);
		assert.equal(serverBadgeTone(name), tone);
	}
	assert.equal(serverBadgeTone(' 书库 '), serverBadgeTone('书库'));
	assert.notEqual(serverBadgeTone('书库'), serverBadgeTone('本子'));
});

test('fetchInfo explains failures', async () => {
	const ok = { name: '本子', version: '0.1.0', archives: 3, require_token: true };
	const reply = (status, body) => async () => new Response(JSON.stringify(body), { status });
	assert.deepEqual(await fetchInfo('http://nas', reply(200, ok)), ok);
	await assert.rejects(fetchInfo('http://nas', reply(404, {})), /404/);
	await assert.rejects(fetchInfo('http://nas', reply(200, { hello: 1 })), /不是 Shuku/);
	await assert.rejects(
		fetchInfo('http://nas', async () => {
			throw new TypeError('network');
		}),
		/连不上/
	);
});

test('fetchInfo retries the same server after Android grants LAN access', async () => {
	const info = { name: '书库', version: '0.1.0', archives: 3, require_token: false };
	const calls = [];
	let granted = false;
	const fetcher = async (url) => {
		calls.push(url);
		if (!granted) throw new TypeError('Failed to fetch');
		return Response.json(info);
	};
	const grant = async () => { calls.push('permission'); granted = true; return true; };
	assert.deepEqual(await fetchInfo('http://192.168.0.231:3002', fetcher, grant), info);
	assert.deepEqual(calls, ['http://192.168.0.231:3002/api/info', 'permission', 'http://192.168.0.231:3002/api/info']);
});

test('fetchInfo does not prompt for a working public server or an HTTP error', async () => {
	const unexpected = () => assert.fail('不应申请局域网权限');
	const ok = { name: '公网书库', version: '0.1.0', archives: 1, require_token: true };
	assert.deepEqual(await fetchInfo('https://example.org', async () => Response.json(ok), unexpected), ok);
	await assert.rejects(fetchInfo('https://example.org', async () => new Response(null, {status: 403}), unexpected), /403/);
});

test('fetchInfo preserves a permission denial and does not retry an offline server indefinitely', async () => {
	let requests = 0;
	const offline = async () => { requests++; throw new TypeError('Failed to fetch'); };
	await assert.rejects(fetchInfo('http://nas', offline, async () => { throw new Error('未获局域网权限'); }), /未获局域网权限/);
	assert.equal(requests, 1);
	await assert.rejects(fetchInfo('http://nas', offline, async () => false), /连不上/);
	assert.equal(requests, 2);
	await assert.rejects(fetchInfo('http://nas', offline, async () => true), /连不上/);
	assert.equal(requests, 4);
});

const ALNUM = 'abcdefghijklmnopqrstuvwxyz0123456789';
const TOK_CHARS = `${ALNUM}-_/?=&#`;

test('属性 4434c2b：rememberPage 剥离 _shuku_open 且 openTarget 仅把令牌放进 hash', async () => {
	await forall('4434c2b', (rng) => ({
		id: rng.string(ALNUM, 1, 8),
		host: `h-${rng.string(ALNUM, 3, 7)}`,
		port: rng.bool() ? `:${rng.int(3000, 9000)}` : '',
		token: rng.bool() ? `tok-${rng.string(TOK_CHARS, 4, 12)}` : null,
		path: `/${rng.string(ALNUM, 1, 8)}`,
		extraKey: rng.string(ALNUM, 1, 5),
		extraVal: rng.string(ALNUM, 1, 5),
		freshAt: rng.bool() ? rng.int(1, 1_000_000) : undefined
	}), ({ id, host, port, token, path, extraKey, extraVal, freshAt }) => {
		const origin = `http://${host}${port}`;
		const from = `${origin}${path}?${extraKey}=${extraVal}&_shuku_open=999`;
		const initial = [server({ id, url: origin, token })];
		const { servers, current } = rememberPage(initial, from, id);
		assert.equal(current, id);
		const saved = new URL(servers[0].lastUrl);
		assert.equal(saved.searchParams.has('_shuku_open'), false);
		assert.equal(saved.searchParams.get(extraKey), extraVal);

		const target = new URL(openTarget(servers[0], freshAt));
		assert.equal(target.searchParams.has('token'), false);
		if (token) {
			assert.equal(target.search.includes(token), false);
			assert.equal(target.search.includes(encodeURIComponent(token)), false);
			assert.equal(new URLSearchParams(target.hash.slice(1)).get('token'), token);
		} else {
			assert.equal(target.hash, '');
		}
		if (freshAt != null) {
			assert.equal(target.searchParams.get('_shuku_open'), String(freshAt));
		}
	});
});

test('属性 OFF-4：同源多服务器按 preferredId 隔离 findServerByOrigin 与 rememberPage', async () => {
	await forall('OFF-4-servers', (rng) => {
		const count = rng.int(2, 5);
		const origin = `http://${rng.string(ALNUM, 3, 7)}:3002`;
		const list = Array.from({ length: count }, (_, idx) => server({
			id: `srv-${idx}-${rng.string(ALNUM, 2, 4)}`,
			name: `书库${idx}`,
			url: origin,
			token: `tok-${idx}-${rng.string(ALNUM, 4, 8)}`,
			lastUrl: `${origin}/a/${idx + 1}`
		}));
		return { origin, list, targetIdx: rng.int(0, count - 1), newArchive: rng.int(10, 99) };
	}, ({ origin, list, targetIdx, newArchive }) => {
		const target = list[targetIdx];
		const sibling = list[(targetIdx + 1) % list.length];
		assert.equal(findServerByOrigin(list, origin, target.id)?.id, target.id);
		const bound = bindServerContext(openTarget(target, 1), target.id);
		const parsedBound = new URL(bound);
		assert.equal(parsedBound.search.includes(target.token), false);
		assert.equal(extractServerContext(bound), target.id);
		const fromUrl = bindServerContext(`${origin}/a/${newArchive}?_shuku_open=1#here`, target.id);
		// 从页面片段恢复目标 ID，覆盖过期全局状态。
		const { servers, current } = rememberPage(list, fromUrl, extractServerContext(fromUrl));
		assert.equal(current, target.id);
		assert.notEqual(current, sibling.id);
		for (let i = 0; i < list.length; i++) {
			assert.equal(servers[i].token, list[i].token);
			if (i === targetIdx) {
				assert.equal(servers[i].lastUrl, `${origin}/a/${newArchive}#here`);
			} else {
				assert.equal(servers[i].lastUrl, list[i].lastUrl);
			}
		}
	});
});

test('属性 c91becd：fetchInfo 对 HTTP 错误不重试，对网络错误至多提示并重试一次', async () => {
	await forall('c91becd', (rng) => ({
		isHttpError: rng.bool(),
		status: rng.pick([401, 403, 404, 500, 502]),
		secondFails: rng.bool(),
		permissionOutcome: rng.pick(['false', 'true', 'throw'])
	}), async ({ isHttpError, status, secondFails, permissionOutcome }) => {
		let requests = 0;
		let prompts = 0;
		const fetcher = async () => {
			requests++;
			if (isHttpError) return new Response('', { status });
			if (requests === 1 || secondFails) throw new TypeError('Failed to fetch');
			return new Response(JSON.stringify({ name: '书库', archives: 3, version: '0.1.0', require_token: true }), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			});
		};
		const retry = async () => {
			prompts++;
			if (permissionOutcome === 'throw') throw new Error('权限被拒');
			return permissionOutcome === 'true';
		};
		if (isHttpError) {
			await assert.rejects(fetchInfo('http://nas', fetcher, retry), new RegExp(`服务器返回 ${status}`));
			assert.equal(prompts, 0);
			assert.equal(requests, 1);
			return;
		}
		if (permissionOutcome === 'true' && !secondFails) {
			const info = await fetchInfo('http://nas', fetcher, retry);
			assert.equal(info.require_token, true);
			assert.equal(prompts, 1);
			assert.equal(requests, 2);
		} else {
			await assert.rejects(fetchInfo('http://nas', fetcher, retry));
			assert.equal(prompts, 1);
			assert.equal(requests, permissionOutcome === 'true' ? 2 : 1);
		}
	});
});

test('属性 P1-6：显式绑定已删除或改址的服务器时，findServerByOrigin 与 rememberPage 拒绝回退到同源兄弟服务器', async () => {
	await forall('P1-6-strict-binding', (rng) => ({
		origin: `http://${rng.string(ALNUM, 3, 7)}:3002`,
		otherOrigin: `http://other-${rng.string(ALNUM, 3, 6)}:3002`,
		archiveId: rng.int(1, 50),
		repinned: rng.bool()
	}), ({ origin, otherOrigin, archiveId, repinned }) => {
		const sibling = server({ id: 's2', name: '兄弟书库', url: origin, token: 'tok-sibling', lastUrl: `${origin}/a/2` });
		const list = repinned
			? [server({ id: 's1', name: '已改址书库', url: otherOrigin, token: 'tok-old', lastUrl: `${otherOrigin}/a/1` }), sibling]
			: [sibling];
		// 无显式绑定时仍可按软性 preferredId 回退到同源服务器。
		assert.equal(findServerByOrigin(list, origin, 's1')?.id, 's2');
		assert.equal(findServerByOrigin(list, origin, 's1', true), null);

		const boundFrom = bindServerContext(`${origin}/a/${archiveId}`, 's1');
		const explicitHashRes = rememberPage(list, boundFrom);
		assert.equal(explicitHashRes.current, null);
		assert.deepEqual(explicitHashRes.servers, list);

		const strictRes = rememberPage(list, `${origin}/a/${archiveId}`, 's1', true);
		assert.equal(strictRes.current, null);
		assert.deepEqual(strictRes.servers, list);

		// 即使回跳 URL 带着兄弟服务器 ID 在软参里，只要页面片段显式绑定 s1，仍必须拒绝归属 s2。
		const conflictRes = rememberPage(list, boundFrom, 's2');
		assert.equal(conflictRes.current, null);
		assert.deepEqual(conflictRes.servers, list);
	});
});

test('属性 NAV-READER：任意阅读器路径（含编码形式）都不写入 lastUrl 且 openTarget 永不直开阅读器', async () => {
	await forall('NAV-READER-sanitize', (rng) => ({
		host: `nas-${rng.string(ALNUM, 3, 6)}`,
		port: rng.int(3000, 9000),
		archiveId: rng.int(1, 9999),
		page: rng.int(0, 500),
		hasPrevBrowse: rng.bool(),
		trailingSlash: rng.bool(),
		encoded: rng.bool()
	}), ({ host, port, archiveId, page, hasPrevBrowse, trailingSlash, encoded }) => {
		const origin = `http://${host}:${port}`;
		const prevBrowse = hasPrevBrowse ? `${origin}/s/${rngHash(archiveId)}` : null;
		const pathPart = encoded ? `/%61/${archiveId}/r%65ad` : `/a/${archiveId}/read`;
		const readerUrl = `${origin}${pathPart}${trailingSlash ? '/' : ''}?page=${page}&_shuku_open=7`;
		const list = [server({ id: 's1', url: origin, lastUrl: prevBrowse })];
		const remembered = rememberPage(list, readerUrl, 's1');
		assert.equal(remembered.current, 's1');
		assert.equal(remembered.servers[0].lastUrl, prevBrowse);

		// Legacy reader lastUrl is sanitized to '/' by openTarget.
		const opened = new URL(openTarget(server({ id: 's1', url: origin, lastUrl: readerUrl })));
		assert.equal(opened.pathname, '/');
	});
});

function rngHash(n) {
	return (n % 97) + 1;
}
