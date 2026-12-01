import assert from 'node:assert/strict';
import { test } from 'node:test';

// 直接加载启动页模块：手选和冷启动必须走相同的导航，不能只测生成 URL 的函数。
class Element extends EventTarget {
	children = [];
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

for (const manual of [true, false]) {
	test(manual ? '手选服务器绕过旧的入口页' : '冷启动重连绕过旧的入口页', async (t) => {
		const server = { id: 's', name: '书库', url: 'http://library', lastUrl: 'http://library/a/2/read?page=3' };
		const ids = new Map();
		const document = {
			getElementById(id) {
				if (!ids.has(id)) ids.set(id, new Element());
				return ids.get(id);
			},
			createElement: () => new Element()
		};
		const navigations = [];
		const globals = {
			document,
			window: { shukuApp: { android: true } },
			localStorage: storage([['shuku.servers', JSON.stringify([server])], ['shuku.current', server.id]]),
			sessionStorage: storage(manual ? [['shuku.started', '1']] : []),
			location: { search: '', assign: (url) => navigations.push(new URL(url)) },
			fetch: async () => Response.json({ name: '书库', archives: 3, require_token: false })
		};
		for (const [name, value] of Object.entries(globals)) {
			const original = Object.getOwnPropertyDescriptor(globalThis, name);
			Object.defineProperty(globalThis, name, { configurable: true, value });
			t.after(() => {
				if (original) Object.defineProperty(globalThis, name, original);
				else delete globalThis[name];
			});
		}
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
