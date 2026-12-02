import assert from 'node:assert/strict';
import { test } from 'node:test';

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

function launcher(t, { servers, started, fetcher, offline = false, search = '', invoke }) {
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
		localStorage: storage(servers.length ? [['shuku.servers', JSON.stringify(servers)], ['shuku.current', servers[0].id]] : []),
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
