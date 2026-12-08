import assert from 'node:assert/strict';
import { test } from 'node:test';
import { forall } from './prop.js';

// 直接加载启动页模块：手选和冷启动必须走相同的导航，不能只测生成 URL 的函数。
class Element extends EventTarget {
	children = [];
	dataset = {};
	classList = { toggle() {} };
	focus() {}
	append(...children) { this.children.push(...children); }
	replaceChildren(...children) { this.children = children; }
	setAttribute() {}
}

function storage(entries) {
	const values = new Map(entries);
	return {
		getItem: (key) => values.get(key) ?? null,
		setItem: (key, value) => values.set(key, value),
		removeItem: (key) => values.delete(key)
	};
}

const info = (name, requireToken = false) => Response.json({
	name, archives: 3, version: '1', require_token: requireToken
});

function launcher(t, { servers, current = servers[0]?.id, started, fetcher, offline = false, search = '', invoke }) {
	const ids = new Map();
	const document = {
		body: { prepend() {} },
		getElementById(id) {
			if (!ids.has(id)) ids.set(id, new Element());
			return ids.get(id);
		},
		createElement: () => new Element()
	};
	const navigations = [];
	const globals = {
		document,
		window: { shukuApp: { android: true, offline }, ...(invoke ? { __TAURI__: { core: { invoke } } } : {}) },
		localStorage: storage(servers.length ? [['shuku.servers', JSON.stringify(servers)], ...(current ? [['shuku.current', current]] : [])] : []),
		sessionStorage: storage(started ? [['shuku.started', '1']] : []),
		history: { replaceState() {} },
		location: { search, pathname: '/index.html', assign: (url) => navigations.push(new URL(url)) },
		fetch: fetcher
	};
	for (const [name, value] of Object.entries(globals)) {
		const original = Object.getOwnPropertyDescriptor(globalThis, name);
		Object.defineProperty(globalThis, name, { configurable: true, value });
		t.after(() => {
			if (original) Object.defineProperty(globalThis, name, original);
			else delete globalThis[name];
		});
	}
	return { document, navigations };
}

for (const manual of [true, false]) {
	test(manual ? '手选服务器绕过旧的入口页' : '冷启动重连绕过旧的入口页', async (t) => {
		const server = { id: 's', name: '书库', url: 'http://library', lastUrl: 'http://library/a/2/read?page=3' };
		const { document, navigations } = launcher(t, {
			servers: [server], started: manual, fetcher: async () => info('书库')
		});
		await import(`../ui/app.js?manual=${manual}`);
		await new Promise((resolve) => setImmediate(resolve));
		if (manual) {
			assert.equal(navigations.length, 0);
			const [item] = document.getElementById('servers').children;
			item.children[0].dispatchEvent(new Event('click'));
			await new Promise((resolve) => setImmediate(resolve));
		}
		assert.equal(navigations.length, 1);
		const [url] = navigations;
		assert.equal(url.origin + url.pathname, 'http://library/a/2/read');
		assert.equal(url.searchParams.get('page'), '3');
		assert.match(url.searchParams.get('_shuku_open'), /^\d+$/);
	});
}

test('旧地址的成功或失败都不能覆盖新地址的连接状态', async (t) => {
	const replies = new Map();
	const { document } = launcher(t, {
		servers: [], started: true,
		fetcher: (url) => new Promise((resolve) => replies.set(new URL(url).hostname, resolve))
	});
	await import('../ui/app.js?form');
	const field = document.getElementById('url');
	for (const host of ['old', 'failed', 'current']) {
		field.value = 'http://' + host;
		field.dispatchEvent(new Event('input'));
		field.dispatchEvent(new Event('change'));
	}
	replies.get('current')(info('当前书库'));
	await new Promise((resolve) => setImmediate(resolve));
	replies.get('old')(info('旧书库', true));
	replies.get('failed')(new Response(null, { status: 503 }));
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(document.getElementById('name').placeholder, '当前书库');
	assert.equal(document.getElementById('token-field').hidden, true);
	assert.match(document.getElementById('status').children[1].textContent, /不要求令牌/);
});

for (const customName of ['', '我的书库']) {
	test(customName ? '换地址时保留自定义名字' : '换地址时保存新服务器的默认名字', async (t) => {
		const { document } = launcher(t, {
			servers: [], started: true, fetcher: async (url) => info(new URL(url).hostname)
		});
		await import(`../ui/app.js?name=${customName}`);
		const address = document.getElementById('url');
		for (const host of ['first', 'second']) {
			if (host === 'second' && customName) document.getElementById('name').value = customName;
			address.value = 'http://' + host;
			address.dispatchEvent(new Event('input'));
			address.dispatchEvent(new Event('change'));
			await new Promise((resolve) => setImmediate(resolve));
		}
		document.getElementById('server-form').dispatchEvent(new Event('submit'));
		await new Promise((resolve) => setImmediate(resolve));
		const [server] = JSON.parse(localStorage.getItem('shuku.servers'));
		assert.equal(server.name, customName || 'second');
		assert.equal(server.url, 'http://second');
	});
}

for (const known of [true, false]) {
	test(known ? '离线卷只使用已保存服务器的地址和令牌' : '未保存的来源不能发起原生下载', async (t) => {
		const calls = [];
		const server = { id: 's', name: '本地书库', url: 'http://library', token: 'fixture-token' };
		const from = known ? 'http://library/a/3' : 'http://unknown/a/3';
		const { document } = launcher(t, {
			servers: [server], started: true, offline: true,
			search: '?' + new URLSearchParams({ from, offline: '3', title: '样本卷', token: 'ignored' }),
			fetcher: async () => info('本地书库', true),
			invoke: async (command, args) => {
				if (command === 'client_info') return { channel: 'stable', version: '0.1.4' };
				if (command.startsWith('plugin:offline|')) calls.push([command, args]);
				return null;
			}
		});
		await import(`../ui/app.js?offline=${known}`);
		assert.deepEqual(calls, []);
		document.getElementById('confirm-offline').dispatchEvent(new Event('click'));
		await new Promise((resolve) => setImmediate(resolve));
		assert.deepEqual(calls, known ? [['plugin:offline|download_book', {
			serverId: 's', serverName: '本地书库', origin: 'http://library', archiveId: 3, token: 'fixture-token'
		}]] : []);
		document.getElementById('open-offline').dispatchEvent(new Event('click'));
		assert.equal(calls.at(-1)[0], 'plugin:offline|open_library');
	});
}

test('属性 55ea837：乱序探测结果与表单切换不能把旧探测写进当前表单', async (t) => {
	await forall('55ea837', (rng) => {
		const steps = rng.array(2, 5, () => ({
			host: `srv-${rng.int(1, 99)}`,
			name: `库-${rng.int(1, 99)}`,
			requireToken: rng.bool(),
			fail: rng.bool(),
			editInputAfter: rng.bool(),
			resetFormAfter: rng.bool()
		}));
		const customName = rng.bool() ? `自定-${rng.int(1, 99)}` : '';
		const resolveOrder = steps.map((_, idx) => idx);
		for (let i = resolveOrder.length - 1; i > 0; i--) {
			const j = rng.int(0, i);
			[resolveOrder[i], resolveOrder[j]] = [resolveOrder[j], resolveOrder[i]];
		}
		return { steps, customName, resolveOrder };
	}, async ({ steps, customName, resolveOrder }, run) => {
		const deferred = new Map();
		const { document } = launcher(t, {
			servers: [],
			started: true,
			fetcher: (url) => new Promise((resolve, reject) => {
				const origin = new URL(url).origin;
				if (!deferred.has(origin)) deferred.set(origin, []);
				deferred.get(origin).push({ resolve, reject });
			})
		});
		await import(`../ui/app.js?prop55=${run}`);
		if (customName) document.getElementById('name').value = customName;
		let expectedActive = null;
		const queue = [];
		for (const step of steps) {
			const origin = `http://${step.host}`;
			document.getElementById('url').value = origin;
			document.getElementById('url').dispatchEvent(new Event('change'));
			queue.push({ origin, step, ticket: deferred.get(origin).at(-1) });
			expectedActive = step;
			if (step.editInputAfter) {
				document.getElementById('url').value = `${origin}/edit`;
				document.getElementById('url').dispatchEvent(new Event('input'));
				expectedActive = null;
			}
			if (step.resetFormAfter) {
				document.getElementById('back').dispatchEvent(new Event('click'));
				document.getElementById('add').dispatchEvent(new Event('click'));
				if (customName) document.getElementById('name').value = customName;
				expectedActive = null;
			}
		}
		for (const idx of resolveOrder) {
			const { step, ticket } = queue[idx];
			if (step.fail) ticket.reject(new TypeError('Failed to fetch'));
			else ticket.resolve(info(step.name, step.requireToken));
			await new Promise((resolve) => setImmediate(resolve));
		}
		assert.equal(document.getElementById('name').value, customName);
		if (expectedActive && !expectedActive.fail) {
			assert.equal(document.getElementById('name').placeholder, expectedActive.name);
			assert.equal(document.getElementById('token-field').hidden, !expectedActive.requireToken);
		} else if (!expectedActive) {
			assert.equal(document.getElementById('status').hidden, true);
			assert.equal(document.getElementById('name').placeholder, '');
		}
	}, { runs: 25 });
});

test('属性 OFF-4：同源多服务器启动页离线下载严格路由到 current 对应服务器与令牌', async (t) => {
	await forall('OFF-4-launcher', (rng) => ({
		host: `nas-${rng.int(1, 50)}`,
		port: rng.int(3000, 9000),
		pickSecond: rng.bool(),
		archiveId: rng.int(1, 500),
		tok1: `tokA-${rng.int(100, 999)}`,
		tok2: `tokB-${rng.int(100, 999)}`
	}), async ({ host, port, pickSecond, archiveId, tok1, tok2 }, run) => {
		const origin = `http://${host}:${port}`;
		const servers = [
			{ id: 's1', name: '书库一', url: origin, token: tok1, lastUrl: `${origin}/a/1` },
			{ id: 's2', name: '书库二', url: origin, token: tok2, lastUrl: `${origin}/a/2` }
		];
		const chosen = servers[pickSecond ? 1 : 0];
		const staleGlobal = servers[pickSecond ? 0 : 1];
		const useQueryParam = run % 2 === 0;
		const fromUrl = useQueryParam
			? `${origin}/a/${archiveId}`
			: `${origin}/a/${archiveId}#_shuku_server=${encodeURIComponent(chosen.id)}`;
		const search = useQueryParam
			? `?server=${encodeURIComponent(chosen.id)}&from=${encodeURIComponent(fromUrl)}&offline=${archiveId}`
			: `?from=${encodeURIComponent(fromUrl)}&offline=${archiveId}`;
		const calls = [];
		const { document, navigations } = launcher(t, {
			servers,
			current: staleGlobal.id,
			started: false,
			offline: true,
			search,
			fetcher: async () => info(chosen.name),
			invoke: async (cmd, payload) => {
				if (cmd === 'client_info') return { channel: 'stable', version: '0.1.5' };
				if (cmd.startsWith('plugin:offline|')) calls.push([cmd, payload]);
				return null;
			}
		});
		await import(`../ui/app.js?propoff=${run}`);
		document.getElementById('confirm-offline').dispatchEvent(new Event('click'));
		await new Promise((resolve) => setImmediate(resolve));
		assert.deepEqual(calls, [['plugin:offline|download_book', {
			serverId: chosen.id,
			serverName: chosen.name,
			origin,
			archiveId,
			token: chosen.token
		}]]);
		const saved = JSON.parse(localStorage.getItem('shuku.servers'));
		assert.equal(saved[pickSecond ? 1 : 0].lastUrl, `${origin}/a/${archiveId}`);
		assert.equal(saved[pickSecond ? 0 : 1].lastUrl, servers[pickSecond ? 0 : 1].lastUrl);
		assert.equal(localStorage.getItem('shuku.current'), chosen.id);
		// 选服重开时导航 URL 必须把 server.id 绑在片段内且不泄露进查询串。
		const listBtns = document.getElementById('servers').children;
		listBtns[pickSecond ? 0 : 1].children[0].dispatchEvent(new Event('click'));
		await new Promise((resolve) => setImmediate(resolve));
		assert.equal(navigations.length, 1);
		assert.equal(navigations[0].search.includes('_shuku_server'), false);
		assert.ok(navigations[0].hash.includes(`_shuku_server=${encodeURIComponent(staleGlobal.id)}`));
	}, { runs: 25 });
});

test('属性 P1-6-launcher：显式绑定的服务器已删除或换址时，离线下载与返回记忆拒绝回退并绝不泄露兄弟令牌', async (t) => {
	let run = 0;
	await forall('P1-6-launcher', (rng) => ({
		host: `host-${rng.string('abcdefghijklmnopqrstuvwxyz', 3, 6)}`,
		port: rng.int(3000, 9999),
		tok2: `secret-${rng.string('abcdefghijklmnopqrstuvwxyz0123456789', 8, 12)}`,
		archiveId: rng.int(1, 200),
		deleted: rng.bool(),
		useQueryParam: rng.bool()
	}), async ({ host, port, tok2, archiveId, deleted, useQueryParam }) => {
		const origin = `http://${host}:${port}`;
		const repinnedOrigin = `http://${host}:${port + 1}`;
		const sibling = { id: 's2', name: '兄弟书库', url: origin, token: tok2, lastUrl: `${origin}/a/9` };
		const servers = deleted
			? [sibling]
			: [{ id: 's1', name: '改址书库', url: repinnedOrigin, token: 'tok-old', lastUrl: `${repinnedOrigin}/a/1` }, sibling];
		const fromUrl = useQueryParam
			? `${origin}/a/${archiveId}`
			: `${origin}/a/${archiveId}#_shuku_server=s1`;
		const search = useQueryParam
			? `?server=s1&from=${encodeURIComponent(fromUrl)}&offline=${archiveId}`
			: `?from=${encodeURIComponent(fromUrl)}&offline=${archiveId}`;
		const calls = [];
		const { document } = launcher(t, {
			servers,
			current: 's2',
			started: false,
			offline: true,
			search,
			fetcher: async () => info(sibling.name),
			invoke: async (cmd, payload) => {
				if (cmd === 'client_info') return { channel: 'stable', version: '0.1.5' };
				if (cmd.startsWith('plugin:offline|')) calls.push([cmd, payload]);
				return null;
			}
		});
		await import(`../ui/app.js?p16=${run++}`);
		assert.equal(document.getElementById('offline-status').hidden, false);
		assert.match(document.getElementById('offline-status').textContent, /请先在客户端保存这台服务器/);
		document.getElementById('confirm-offline').dispatchEvent(new Event('click'));
		await new Promise((resolve) => setImmediate(resolve));
		assert.deepEqual(calls, []);
		const saved = JSON.parse(localStorage.getItem('shuku.servers'));
		assert.equal(saved.find((item) => item.id === 's2').lastUrl, `${origin}/a/9`);
	}, { runs: 20 });
});
