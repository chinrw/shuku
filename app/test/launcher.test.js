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

function launcher(t, {
	servers,
	current = servers[0]?.id,
	started,
	fetcher,
	offline = false,
	search = '',
	invoke,
	historyEntries = 1,
	syncPopState = true,
	extraStorage = [],
	onAssign
}) {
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
	const replaceNavigations = [];
	const backs = [];
	const windowTarget = new EventTarget();
	const stack = Array.from({ length: Math.max(1, historyEntries) }, () => ({ state: null, url: '/index.html' }));
	let index = stack.length - 1;
	const pendingPops = [];
	const history = {
		get length() { return stack.length; },
		get index() { return index; },
		get state() { return stack[index]?.state ?? null; },
		pushState(state, _title, url = '') {
			stack.splice(index + 1);
			stack.push({ state, url });
			index = stack.length - 1;
		},
		replaceState(state, _title, url = '') {
			stack[index] = { state, url };
		},
		back() {
			backs.push(index);
			const apply = () => {
				if (index > 0) {
					index -= 1;
					windowTarget.dispatchEvent(new Event('popstate'));
				}
			};
			if (syncPopState) apply();
			else pendingPops.push(apply);
		}
	};
	windowTarget.shukuApp = { android: true, offline };
	if (invoke) windowTarget.__TAURI__ = { core: { invoke } };
	const initialLocal = [
		...(servers.length ? [['shuku.servers', JSON.stringify(servers)], ...(current ? [['shuku.current', current]] : [])] : []),
		...extraStorage
	];
	const globals = {
		document,
		window: windowTarget,
		localStorage: storage(initialLocal),
		sessionStorage: storage(started ? [['shuku.started', '1']] : []),
		history,
		location: {
			search,
			pathname: '/index.html',
			assign: (url) => {
				onAssign?.(url);
				navigations.push(new URL(url));
			},
			replace: (url) => replaceNavigations.push(new URL(url))
		},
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
	return {
		document,
		window: windowTarget,
		navigations,
		replaceNavigations,
		backs,
		history,
		flushPops: () => { while (pendingPops.length) pendingPops.shift()(); }
	};
}

for (const manual of [true, false]) {
	test(manual ? '手选服务器登记延迟清历史并用 assign 保留失败可回退能力' : '冷启动重连登记延迟清历史并用 assign 保留失败可回退能力', async (t) => {
		const server = { id: 's', name: '书库', url: 'http://library', lastUrl: 'http://library/s/2?sort=date' };
		const armed = [];
		const { document, navigations, replaceNavigations } = launcher(t, {
			servers: [server],
			started: manual,
			fetcher: async () => info('书库'),
			invoke: async (command, args) => {
				if (command === 'client_info') return { channel: 'stable', version: '0.1.8' };
				if (command === 'plugin:nav|arm_history_clear') armed.push(args);
				return null;
			}
		});
		await import(`../ui/app.js?manual=${manual}`);
		await new Promise((resolve) => setImmediate(resolve));
		if (manual) {
			assert.equal(navigations.length, 0);
			const [item] = document.getElementById('servers').children;
			item.children[0].dispatchEvent(new Event('click'));
			await new Promise((resolve) => setImmediate(resolve));
		}
		assert.equal(replaceNavigations.length, 0);
		assert.equal(navigations.length, 1);
		assert.deepEqual(armed, [{ origin: 'http://library' }]);
		const [url] = navigations;
		assert.equal(url.origin + url.pathname, 'http://library/s/2');
		assert.equal(url.searchParams.get('sort'), 'date');
		assert.match(url.searchParams.get('_shuku_open'), /^\d+$/);
	});
}

test('点击服务器卡片立即显示正在连接并禁用按钮，且过期初始探测不会覆盖该状态，角标带确定色调', async (t) => {
	const servers = [
		{ id: 's1', name: '书库', url: 'http://library', lastUrl: 'http://library/' },
		{ id: 's2', name: '本子', url: 'http://doujin', lastUrl: 'http://doujin/' }
	];
	const pending = [];
	const { document, navigations } = launcher(t, {
		servers,
		started: true,
		fetcher: (url) => new Promise((resolve, reject) => pending.push({ url, resolve, reject })),
		invoke: async (command) => {
			if (command === 'client_info') return { channel: 'stable', version: '0.2.5', managed: false };
			if (command === 'plugin:lan|after_failure') return { retry: false };
			return null;
		}
	});
	await import('../ui/app.js?connecting-feedback');
	const items = document.getElementById('servers').children;
	const firstBtn = items[0].children[0];
	const secondBtn = items[1].children[0];
	const firstBadge = firstBtn.children[0];
	const secondBadge = secondBtn.children[0];
	const firstState = firstBtn.children[1].children[2];

	// Deterministic server-name tones are assigned via data-tone without inline styles.
	assert.match(firstBadge.dataset.tone, /^\d+$/);
	assert.match(secondBadge.dataset.tone, /^\d+$/);
	assert.notEqual(firstBadge.dataset.tone, secondBadge.dataset.tone);

	// Resolve initial probe for s1 as offline first, then click s1 while a second probe is pending.
	pending[0].reject(new TypeError('network down'));
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(firstState.className, 'state offline');
	assert.equal(firstState.textContent, '连不上这个地址');

	firstBtn.dispatchEvent(new Event('click'));
	assert.equal(firstBtn.disabled, true);
	assert.equal(firstState.className, 'state');
	assert.equal(firstState.textContent, '正在连接…');

	// Resolve click probe and confirm card re-enables and navigates.
	pending[2].resolve(info('书库'));
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(firstBtn.disabled, false);
	assert.equal(firstState.className, 'state online');
	assert.equal(firstState.textContent, '在线 · 3 本');
	assert.equal(navigations.length, 1);

	// Also verify a stale initial probe settling after click does not clobber "正在连接…".
	const secondState = secondBtn.children[1].children[2];
	secondBtn.dispatchEvent(new Event('click'));
	assert.equal(secondBtn.disabled, true);
	assert.equal(secondState.className, 'state');
	assert.equal(secondState.textContent, '正在连接…');
	pending[1].reject(new TypeError('stale initial timeout'));
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(secondState.className, 'state');
	assert.equal(secondState.textContent, '正在连接…');
	pending[3].reject(new TypeError('still offline'));
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(secondBtn.disabled, false);
	assert.equal(secondState.className, 'state offline');
	assert.equal(secondState.textContent, '连不上这个地址');
});

test('升级后残留的阅读器 lastUrl 会在启动时清洗并回落到书库首页', async (t) => {
	const server = { id: 's', name: '书库', url: 'http://library', lastUrl: 'http://library/%61/2/r%65ad?page=3' };
	const { navigations } = launcher(t, {
		servers: [server], started: false, fetcher: async () => info('书库')
	});
	await import('../ui/app.js?sanitize-legacy-reader');
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(navigations.length, 1);
	assert.equal(navigations[0].origin + navigations[0].pathname, 'http://library/');
	const saved = JSON.parse(localStorage.getItem('shuku.servers'));
	assert.equal(saved[0].lastUrl, null);
});

test('添加/编辑服务器表单压入历史栈，异步 popstate、快点重开及删最后一台服务器均无鬼步', async (t) => {
	const server = { id: 's', name: '书库', url: 'http://library', lastUrl: null };
	const { document, history, backs, flushPops } = launcher(t, {
		servers: [server], started: true, fetcher: async () => info('书库'), syncPopState: false
	});
	await import('../ui/app.js?form-history');
	assert.equal(document.getElementById('list').hidden, false);
	assert.equal(document.getElementById('form').hidden, true);
	assert.equal(history.index, 0);

	// Opening the form pushes one history entry; async Back moves index & fires popstate together.
	document.getElementById('add').dispatchEvent(new Event('click'));
	assert.equal(document.getElementById('form').hidden, false);
	assert.equal(history.index, 1);
	assert.equal(history.state?.shukuLauncherForm, true);
	history.back();
	// Before popstate settles, index has not yet decremented (realistic browser timing).
	assert.equal(history.index, 1);
	flushPops();
	assert.equal(document.getElementById('form').hidden, true);
	assert.equal(document.getElementById('list').hidden, false);
	assert.equal(history.index, 0);
	assert.equal(history.state, null);

	// Clicking UI back closes immediately and tolerates a rapid re-open before index/popstate settle.
	document.getElementById('add').dispatchEvent(new Event('click'));
	assert.equal(history.index, 1);
	const backsBefore = backs.length;
	document.getElementById('back').dispatchEvent(new Event('click'));
	assert.equal(document.getElementById('form').hidden, true);
	assert.equal(backs.length, backsBefore + 1);
	document.getElementById('add').dispatchEvent(new Event('click'));
	flushPops();
	assert.equal(document.getElementById('form').hidden, false);
	assert.equal(history.index, 1);
	assert.equal(history.state?.shukuLauncherForm, true);

	// Deleting the last server consumes the form history entry so the empty form sits at root index 0.
	document.getElementById('back').dispatchEvent(new Event('click'));
	flushPops();
	document.getElementById('toggle-edit').dispatchEvent(new Event('click'));
	document.getElementById('servers').children[0].children[0].dispatchEvent(new Event('click'));
	assert.equal(document.getElementById('form').hidden, false);
	assert.equal(history.index, 1);
	document.getElementById('remove').dispatchEvent(new Event('click'));
	document.getElementById('remove').dispatchEvent(new Event('click'));
	flushPops();
	assert.equal(document.getElementById('form').hidden, false);
	assert.equal(document.getElementById('back').hidden, true);
	assert.equal(history.index, 0);
	assert.equal(history.state, null);
});

test('OfflineActivity 期间 MainActivity 被销毁重建后，用不含令牌的待返回标记恢复原在线阅读页且不改 lastUrl', async (t) => {
	const server = { id: 's', name: '本地书库', url: 'http://library', token: 'secret-tok', lastUrl: 'http://library/s/7' };
	const armed = [];
	const { navigations } = launcher(t, {
		servers: [server],
		started: false,
		offline: true,
		extraStorage: [[
			'shuku.pendingOfflineReturn',
			JSON.stringify({ serverId: 's', url: 'http://library/a/3/read?page=5', createdAt: Date.now() })
		]],
		fetcher: async () => info('本地书库', true),
		invoke: async (command, args) => {
			if (command === 'client_info') return { channel: 'stable', version: '0.1.8' };
			if (command === 'plugin:nav|arm_history_clear') armed.push(args);
			return null;
		}
	});
	await import('../ui/app.js?offline-return-recover');
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(localStorage.getItem('shuku.pendingOfflineReturn'), null);
	assert.deepEqual(armed, [{ origin: 'http://library' }]);
	assert.equal(navigations.length, 1);
	assert.equal(navigations[0].pathname, '/login');
	assert.equal(navigations[0].searchParams.get('next'), '/a/3/read?page=5');
	assert.ok(navigations[0].hash.includes('token=secret-tok'));
	const saved = JSON.parse(localStorage.getItem('shuku.servers'));
	assert.equal(saved[0].lastUrl, 'http://library/s/7');
});

test('过期或未知服务器的 pendingOfflineReturn 会被安全丢弃且不泄露兄弟令牌', async (t) => {
	const sibling = { id: 's2', name: '兄弟书库', url: 'http://library', token: 'sibling-tok', lastUrl: 'http://library/s/2' };
	const { navigations } = launcher(t, {
		servers: [sibling],
		current: 's2',
		started: true,
		offline: true,
		extraStorage: [[
			'shuku.pendingOfflineReturn',
			JSON.stringify({ serverId: 'deleted', url: 'http://library/a/9/read?page=1', createdAt: Date.now() })
		]],
		fetcher: async () => info('兄弟书库', true)
	});
	await import('../ui/app.js?offline-return-reject');
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(localStorage.getItem('shuku.pendingOfflineReturn'), null);
	assert.equal(navigations.length, 0);
});

test('并发点服务器与离线操作由 navGeneration 互斥，且打开表单会收起离线确认卡', async (t) => {
	const server = { id: 's', name: '本地书库', url: 'http://library', token: null, lastUrl: 'http://library/' };
	let releaseArm;
	const offlineCalls = [];
	const { document, navigations, backs } = launcher(t, {
		servers: [server],
		started: true,
		offline: true,
		historyEntries: 2,
		search: '?' + new URLSearchParams({ from: 'http://library/a/3/read?page=2', offline: '3', title: '样本卷' }),
		fetcher: async () => info('本地书库', false),
		invoke: async (command) => {
			if (command === 'client_info') return { channel: 'stable', version: '0.1.8' };
			if (command === 'plugin:nav|arm_history_clear') {
				await new Promise((resolve) => { releaseArm = resolve; });
				return null;
			}
			if (command.startsWith('plugin:offline|')) offlineCalls.push(command);
			return null;
		}
	});
	await import('../ui/app.js?nav-race');
	assert.equal(document.getElementById('offline-request').hidden, false);

	// Click server to start open(); while arm_history_clear is in flight, tap open-offline.
	document.getElementById('servers').children[0].children[0].dispatchEvent(new Event('click'));
	await new Promise((resolve) => setImmediate(resolve));
	document.getElementById('open-offline').dispatchEvent(new Event('click'));
	releaseArm();
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(navigations.length, 0);
	assert.deepEqual(offlineCalls, ['plugin:offline|open_library']);

	// Opening the form hides the offline card cleanly without invoking history.back().
	document.getElementById('offline-request').hidden = false;
	document.getElementById('add').dispatchEvent(new Event('click'));
	assert.equal(document.getElementById('form').hidden, false);
	assert.equal(document.getElementById('offline-request').hidden, true);
	assert.equal(backs.length, 0);

	// Reverse direction: while confirm-offline is probing serverInfo, clicking a server cancels it.
	let releaseOfflineProbe;
	const reverseCalls = [];
	const rev = launcher(t, {
		servers: [server],
		started: true,
		offline: true,
		historyEntries: 2,
		search: '?' + new URLSearchParams({ from: 'http://library/a/3/read?page=2', offline: '3', title: '样本卷' }),
		fetcher: () => new Promise((resolve) => {
			if (!releaseOfflineProbe) releaseOfflineProbe = () => resolve(info('本地书库', false));
			else resolve(info('本地书库', false));
		}),
		invoke: async (command) => {
			if (command === 'client_info') return { channel: 'stable', version: '0.1.8' };
			if (command.startsWith('plugin:offline|')) reverseCalls.push(command);
			return null;
		}
	});
	await import('../ui/app.js?nav-race-reverse');
	// Flush initial list probe; next fetcher call will pause confirm-offline.
	releaseOfflineProbe();
	releaseOfflineProbe = null;
	rev.document.getElementById('confirm-offline').dispatchEvent(new Event('click'));
	rev.document.getElementById('servers').children[0].children[0].dispatchEvent(new Event('click'));
	releaseOfflineProbe();
	await new Promise((resolve) => setImmediate(resolve));
	assert.deepEqual(reverseCalls, []);
	assert.equal(rev.navigations.length, 1);
});

test('pageshow bfcache 恢复和 assign 抛错均会复位 opening，且首次非持久化 pageshow 不打断冷启动', async (t) => {
	const server = { id: 's', name: '书库', url: 'http://library', lastUrl: 'http://library/' };
	const pending = [];
	const flushFetches = () => {
		while (pending.length) pending.shift()(info('书库'));
	};
	let failOnce = true;
	const { document, window: win, navigations } = launcher(t, {
		servers: [server],
		started: false,
		fetcher: () => new Promise((resolve) => pending.push(resolve)),
		onAssign: () => {
			if (failOnce) {
				failOnce = false;
				throw new Error('transient nav failure');
			}
		}
	});
	await import('../ui/app.js?pageshow-reset');

	// Non-persisted initial pageshow must NOT cancel pending cold-start autoOpen.
	const initialPageShow = new Event('pageshow');
	initialPageShow.persisted = false;
	win.dispatchEvent(initialPageShow);

	// Let cold-start probe resolve; first location.assign throws and resets opening cleanly.
	flushFetches();
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(navigations.length, 0);

	// Manual retry now succeeds.
	document.getElementById('servers').children[0].children[0].dispatchEvent(new Event('click'));
	flushFetches();
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(navigations.length, 1);

	// Returning from bfcache (persisted=true) resets opening so opening again works.
	const bfcacheShow = new Event('pageshow');
	bfcacheShow.persisted = true;
	win.dispatchEvent(bfcacheShow);
	document.getElementById('servers').children[0].children[0].dispatchEvent(new Event('click'));
	flushFetches();
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(navigations.length, 2);
});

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
	test(known ? '离线卷只使用已保存服务器的地址和令牌，完成后自动返回原页面且不覆写 lastUrl' : '未保存的来源不能发起原生下载', async (t) => {
		const calls = [];
		const server = { id: 's', name: '本地书库', url: 'http://library', token: 'fixture-token', lastUrl: 'http://library/s/9' };
		const from = known ? 'http://library/a/3/read?page=4' : 'http://unknown/a/3/read?page=4';
		let seenPendingDuringDownload = null;
		const { document, backs } = launcher(t, {
			servers: [server], started: true, offline: true, historyEntries: 2,
			search: '?' + new URLSearchParams({ from, offline: '3', title: '样本卷', token: 'ignored' }),
			fetcher: async () => info('本地书库', true),
			invoke: async (command, args) => {
				if (command === 'client_info') return { channel: 'stable', version: '0.1.8' };
				if (command === 'plugin:offline|download_book') {
					seenPendingDuringDownload = localStorage.getItem('shuku.pendingOfflineReturn');
				}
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
		if (known) {
			const pending = JSON.parse(seenPendingDuringDownload);
			assert.equal(pending.serverId, 's');
			assert.equal(pending.url, 'http://library/a/3/read?page=4');
			assert.equal(seenPendingDuringDownload.includes('fixture-token'), false);
		} else {
			assert.equal(seenPendingDuringDownload, null);
		}
		assert.equal(localStorage.getItem('shuku.pendingOfflineReturn'), null);
		assert.equal(backs.length, known ? 1 : 0);
		const saved = JSON.parse(localStorage.getItem('shuku.servers'));
		assert.equal(saved[0].lastUrl, 'http://library/s/9');
		document.getElementById('open-offline').dispatchEvent(new Event('click'));
		assert.equal(calls.at(-1)[0], 'plugin:offline|open_library');
	});
}

test('从远端页面进入离线下载确认页时点取消会直接退回原页面', async (t) => {
	const server = { id: 's', name: '本地书库', url: 'http://library', token: null, lastUrl: 'http://library/' };
	const { document, backs } = launcher(t, {
		servers: [server], started: true, offline: true, historyEntries: 2,
		search: '?' + new URLSearchParams({ from: 'http://library/a/3/read?page=2', offline: '3', title: '样本卷' }),
		fetcher: async () => info('本地书库', false)
	});
	await import('../ui/app.js?offline-cancel');
	assert.equal(document.getElementById('offline-request').hidden, false);
	document.getElementById('cancel-offline').dispatchEvent(new Event('click'));
	assert.equal(document.getElementById('offline-request').hidden, true);
	assert.equal(backs.length, 1);
	const saved = JSON.parse(localStorage.getItem('shuku.servers'));
	assert.equal(saved[0].lastUrl, 'http://library/');
});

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
		const { document, navigations, backs } = launcher(t, {
			servers,
			current: staleGlobal.id,
			started: false,
			offline: true,
			historyEntries: 2,
			search,
			fetcher: async () => info(chosen.name),
			invoke: async (cmd, payload) => {
				if (cmd === 'client_info') return { channel: 'stable', version: '0.1.8' };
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
		assert.equal(backs.length, 1);
		const saved = JSON.parse(localStorage.getItem('shuku.servers'));
		// Offline handoff preserves each server's saved browse lastUrl without overwriting it.
		assert.equal(saved[pickSecond ? 1 : 0].lastUrl, servers[pickSecond ? 1 : 0].lastUrl);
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

test('localStorage 损坏时不崩溃启动页，自动清为干净列表并进入添加表单', async (t) => {
	for (const corrupt of ['{corrupt-json', '{"not":"an-array"}', 'null']) {
		const { document } = launcher(t, {
			servers: [],
			started: true,
			extraStorage: [['shuku.servers', corrupt]],
			fetcher: async () => info('书库')
		});
		await import(`../ui/app.js?corrupt=${encodeURIComponent(corrupt)}`);
		assert.equal(document.getElementById('form').hidden, false);
		assert.equal(document.getElementById('list').hidden, true);
		assert.equal(localStorage.getItem('shuku.servers'), '[]');
	}
});

test('需要令牌的提示包含完整控制台路径，且保存表单即使在先前的 open 尚未结束时仍持久化服务器', async (t) => {
	let releaseArm;
	const existing = { id: 's1', name: '旧库', url: 'http://old', token: null, lastUrl: null };
	const { document } = launcher(t, {
		servers: [existing],
		started: true,
		fetcher: async (url) => info(new URL(url).hostname, new URL(url).hostname === 'protected'),
		invoke: async (command) => {
			if (command === 'client_info') return { channel: 'stable', version: '0.2.7', managed: false };
			if (command === 'plugin:nav|arm_history_clear') {
				await new Promise((resolve) => { releaseArm = resolve; });
				return null;
			}
			return null;
		}
	});
	await import('../ui/app.js?save-persist-and-breadcrumb');

	// Trigger an in-flight open() that stalls inside arm_history_clear (opening === true).
	document.getElementById('servers').children[0].children[0].dispatchEvent(new Event('click'));
	await new Promise((resolve) => setImmediate(resolve));

	// Open the Add Server form and check the updated token guidance breadcrumb.
	document.getElementById('add').dispatchEvent(new Event('click'));
	document.getElementById('url').value = 'http://protected';
	document.getElementById('url').dispatchEvent(new Event('input'));
	document.getElementById('server-form').dispatchEvent(new Event('submit'));
	await new Promise((resolve) => setImmediate(resolve));
	assert.match(document.getElementById('status').children[1].textContent, /设置 › 网络与安全 › 设备令牌/);

	// Now submit a valid server while opening is still true from the stalled earlier open().
	document.getElementById('url').value = 'http://fresh';
	document.getElementById('url').dispatchEvent(new Event('input'));
	document.getElementById('server-form').dispatchEvent(new Event('submit'));
	await new Promise((resolve) => setImmediate(resolve));

	const saved = JSON.parse(localStorage.getItem('shuku.servers'));
	assert.equal(saved.some((entry) => entry.url === 'http://fresh'), true);
	releaseArm?.();
});
